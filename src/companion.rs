//! REQ-PAP-278 / DET-PAP-273: installation-scoped, identity-explicit read access.
use crate::{identities::IdentityRegistry, p2p::PeerStore, store::DocumentStore};
use papyrus_companion::{
    Document, Error, Identity, Library, Request, Response, Result, SearchExclusions, SearchHealth,
    SearchIdentityStatus, SearchPhase, SearchQueryOutcome, SearchResult, SearchScope, SearchStatus,
    Server, SnippetFragment, Source, TreeFolder, CAPABILITY_DOCUMENT_STREAM,
    CAPABILITY_LIBRARY_TREE, CAPABILITY_SEARCH, PAGE_SIZE,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, OnceLock, Weak},
};

impl IdentityRegistry {
    pub async fn companion(self: &Arc<Self>) -> Result<Arc<Server>> {
        self.companion
            .get_or_try_init(|| async {
                Server::bind(
                    &self.companion_root(),
                    Arc::new(DesktopLibrary(Arc::downgrade(self))),
                    self.companion_local_only(),
                )
                .await
            })
            .await
            .cloned()
    }
    pub async fn resume_companion(self: &Arc<Self>) -> Result<()> {
        if self.companion_root().exists() {
            self.companion().await?;
        }
        Ok(())
    }
    pub fn companion_started(&self) -> bool {
        self.companion.get().is_some()
    }
}

pub struct DesktopLibrary(pub Weak<IdentityRegistry>);
#[async_trait::async_trait]
impl Library for DesktopLibrary {
    async fn read(&self, request: Request) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        if let Request::Identities {} = request {
            let mut identities = registry
                .list()
                .into_iter()
                .map(|p| Identity {
                    fingerprint: p.fingerprint,
                    display_name: p.display_name,
                    state: serde_json::to_value(p.state)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_else(|| "unavailable".into()),
                })
                .collect::<Vec<_>>();
            identities.extend(registry.list_retired().into_iter().map(|p| Identity {
                fingerprint: p.fingerprint,
                display_name: p.display_name.unwrap_or_default(),
                state: "retired".into(),
            }));
            identities.sort_by(|a, b| a.fingerprint.cmp(&b.fingerprint));
            return Ok(Response::Identities {
                identities,
                // Issue #1675: documents stream as a header plus raw bytes.
                capabilities: vec![
                    CAPABILITY_LIBRARY_TREE.into(),
                    CAPABILITY_SEARCH.into(),
                    CAPABILITY_DOCUMENT_STREAM.into(),
                ],
            });
        }
        if let Request::LibraryTree { identity, archived } = &request {
            return companion_tree(&registry, identity, *archived).await;
        }
        if let Request::Search {
            query,
            scope,
            archived,
            limit,
        } = &request
        {
            return companion_search(&registry, query, scope, *archived, *limit).await;
        }
        if let Request::SearchRetry { identities } = &request {
            return companion_search_retry(&registry, identities);
        }
        let identity = match &request {
            Request::Documents { identity, .. } | Request::Read { identity, .. } => {
                identity.clone()
            }
            _ => return Err(Error("Unsupported companion operation")),
        };
        let (root, _guard) = registry
            .companion_profile(&identity)
            .await
            .map_err(|_| Error("Identity is unavailable"))?;
        let current = registry.current();
        let store = if current.fingerprint == identity {
            current.store.clone()
        } else {
            Arc::new(DocumentStore::for_companion_read(
                root.join("documents"),
                identity.clone(),
            ))
        };
        // Existing read methods only; constructing this handle must not create an Inbox.
        let peers = PeerStore {
            root: root.clone(),
            lock: Arc::new(Mutex::new(())),
        };
        match request {
            Request::Documents { offset, .. } => {
                document_page(&identity, &root, &store, &peers, offset)
            }
            Request::Read {
                source,
                document_id,
                version,
                ..
            } => read_one(&identity, &store, &peers, source, &document_id, version),
            _ => Err(Error("Unsupported companion operation")),
        }
    }
}

async fn companion_tree(
    registry: &Arc<IdentityRegistry>,
    identity: &str,
    archived: bool,
) -> Result<Response> {
    let (root, _guard) = registry
        .companion_profile(identity)
        .await
        .map_err(|_| Error("Identity is unavailable"))?;
    let current = registry.current();
    let store = if current.fingerprint == identity {
        current.store.clone()
    } else {
        Arc::new(DocumentStore::for_companion_read(
            root.join("documents"),
            identity.to_string(),
        ))
    };
    let folders = if current.fingerprint == identity {
        current.folders.clone()
    } else {
        Arc::new(
            crate::library_folders::FolderIndex::new(&root)
                .map_err(|_| Error("Cannot read library folders"))?,
        )
    };
    let peers = PeerStore {
        root: root.clone(),
        lock: Arc::new(Mutex::new(())),
    };
    let identity = identity.to_string();
    // Keep the profile gate while the snapshot runs off the connection thread.
    let projection = tokio::task::spawn_blocking(move || {
        project_companion_tree(&identity, archived, &root, &store, &folders, &peers)
    })
    .await
    .map_err(|_| Error("Cannot read library folders"))?;
    drop(_guard);
    projection
}

fn project_companion_tree(
    identity: &str,
    archived: bool,
    root: &Path,
    store: &DocumentStore,
    folders: &crate::library_folders::FolderIndex,
    peers: &PeerStore,
) -> Result<Response> {
    // The tree is the explicit complete snapshot. Paged reads do not use it.
    let catalogue = snapshot_documents(identity, root, store, peers)?;
    let local = catalogue
        .iter()
        .filter(|document| document.source == Source::Local)
        .cloned()
        .collect::<Vec<_>>();
    let assigned = folders
        .folders_for(local.iter().map(|document| document.document_id.as_str()))
        .map_err(|_| Error("Cannot read library folders"))?;
    let build = |parent: Option<&str>| -> Result<Vec<TreeFolder>> {
        fn recurse(
            folders: &crate::library_folders::FolderIndex,
            local: &[Document],
            assigned: &std::collections::HashMap<String, Option<String>>,
            archived: bool,
            parent: Option<&str>,
            nodes: &mut usize,
        ) -> Result<Vec<TreeFolder>> {
            let mut output = Vec::new();
            for folder in folders
                .children(parent)
                .map_err(|_| Error("Cannot read library folders"))?
            {
                *nodes += 1;
                if *nodes > 10_000 {
                    return Err(Error("Library tree has too many folders"));
                }
                let members = local
                    .iter()
                    .filter(|document| {
                        assigned[&document.document_id].as_deref() == Some(folder.id.as_str())
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                output.push(TreeFolder {
                    id: folder.id.clone(),
                    name: folder.name,
                    count: members.len(),
                    folders: recurse(folders, local, assigned, archived, Some(&folder.id), nodes)?,
                    documents: members
                        .into_iter()
                        .filter(|document| archived || !document.archived)
                        .collect(),
                });
            }
            Ok(output)
        }
        recurse(folders, &local, &assigned, archived, parent, &mut 0)
    };
    let tree = build(None)?;
    let documents = local
        .into_iter()
        .filter(|document| {
            assigned[&document.document_id].is_none() && (archived || !document.archived)
        })
        .collect::<Vec<_>>();
    let inbox = catalogue
        .iter()
        .filter(|document| document.source == Source::Inbox)
        .cloned()
        .collect::<Vec<_>>();
    let publications = catalogue
        .iter()
        .filter(|document| document.source == Source::Publication)
        .cloned()
        .collect::<Vec<_>>();
    let canonical =
        serde_json::to_vec(&(identity, archived, &tree, &documents, &inbox, &publications))
            .map_err(|_| Error("Cannot encode library tree"))?;
    let generation = Sha256::digest(&canonical)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(Response::LibraryTree {
        identity: identity.to_string(),
        archived,
        generation,
        folders: tree,
        documents,
        inbox,
        publications,
    })
}

async fn companion_search(
    registry: &Arc<IdentityRegistry>,
    query: &str,
    scope: &SearchScope,
    archived: bool,
    limit: usize,
) -> Result<Response> {
    if query.chars().count() > 256 {
        return Err(Error("Search is limited to 256 characters"));
    }
    if !(1..=50).contains(&limit) {
        return Err(Error("Search limit must be between 1 and 50"));
    }
    let all_targets = registry
        .search_targets()
        .map_err(|_| Error("Search identities are unavailable"))?;
    let targets = match scope {
        SearchScope::All => all_targets,
        SearchScope::Identity { fingerprint } => {
            let selected = all_targets
                .into_iter()
                .find(|(profile, _)| profile.fingerprint == *fingerprint)
                .ok_or(Error("Search identity is unavailable"))?;
            vec![selected]
        }
    };
    let jobs = targets.into_iter().map(|(profile, service)| {
        let query = query.to_string();
        async move {
            let identity_ref = profile.fingerprint;
            let identity_label = profile.display_name;
            let captured = service.status();
            let label = identity_label.clone();
            let budget = crate::search::QueryBudget::interactive();
            let _cancel_on_drop = crate::search::CancelQuery(budget.clone());
            let task = tokio::task::spawn_blocking(move || {
                service.search_with_budget(&query, archived, limit, &label, &budget)
            });
            (identity_ref, identity_label, captured, task.await)
        }
    });
    let mut identities = Vec::new();
    let mut results = Vec::new();
    let mut rebuilding = Vec::new();
    let mut failed = Vec::new();
    let mut content_complete = true;
    let mut results_complete = true;
    let mut has_more = false;
    for (identity_ref, identity_label, captured, outcome) in futures::future::join_all(jobs).await {
        let (status, query_outcome, error_category, response_results) = match outcome {
            Ok(Ok(response)) => {
                has_more |= response.has_more;
                (
                    response.status,
                    SearchQueryOutcome::Complete,
                    None,
                    response.results,
                )
            }
            Ok(Err(_)) => (
                captured,
                SearchQueryOutcome::Failed,
                Some("query_failed".to_string()),
                Vec::new(),
            ),
            Err(_) => (
                captured,
                SearchQueryOutcome::Failed,
                Some("worker_failed".to_string()),
                Vec::new(),
            ),
        };
        let complete = matches!(status.health, crate::search::SearchHealth::Ready);
        content_complete &= complete;
        results_complete &= complete && query_outcome == SearchQueryOutcome::Complete;
        if !complete {
            match status.health {
                crate::search::SearchHealth::Failed => failed.push(identity_ref.clone()),
                crate::search::SearchHealth::Dirty | crate::search::SearchHealth::Rebuilding => {
                    rebuilding.push(identity_ref.clone())
                }
                _ => {}
            }
        }
        results.extend(response_results.into_iter().map(companion_search_result));
        identities.push(SearchIdentityStatus {
            identity_ref,
            identity_label,
            status: companion_search_status(status),
            query_outcome,
            query_error_category: error_category,
        });
    }
    identities.sort_by(|a, b| a.identity_ref.cmp(&b.identity_ref));
    results.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.modified_at.cmp(&a.modified_at))
            .then(a.identity_ref.cmp(&b.identity_ref))
            .then(a.document_id.cmp(&b.document_id))
    });
    has_more |= results.len() > limit;
    results.truncate(limit);
    Ok(Response::Search {
        query: query.to_string(),
        scope: scope.clone(),
        include_archived: archived,
        content_complete,
        results_complete,
        has_more,
        identities,
        rebuilding_identities: rebuilding,
        failed_identities: failed,
        results,
    })
}

fn companion_search_retry(
    registry: &Arc<IdentityRegistry>,
    identities: &[String],
) -> Result<Response> {
    let targets = registry
        .search_targets()
        .map_err(|_| Error("Search identities are unavailable"))?;
    let mut requested = identities.to_vec();
    requested.sort();
    requested.dedup();
    if requested.is_empty() || requested.len() != identities.len() {
        return Err(Error("Invalid search retry identities"));
    }
    for identity in &requested {
        let service = targets
            .iter()
            .find(|(profile, _)| profile.fingerprint == *identity)
            .map(|(_, service)| service)
            .ok_or(Error("Search identity is unavailable"))?;
        if !service.status().retryable {
            return Err(Error("Search identity is not retryable"));
        }
    }
    for identity in &requested {
        if let Some((_, service)) = targets
            .iter()
            .find(|(profile, _)| profile.fingerprint == *identity)
        {
            service.retry();
        }
    }
    Ok(Response::SearchRetryAccepted {
        identities: requested,
    })
}

fn companion_search_status(value: crate::search::SearchStatus) -> SearchStatus {
    SearchStatus {
        health: match value.health {
            crate::search::SearchHealth::Ready => SearchHealth::Ready,
            crate::search::SearchHealth::Partial => SearchHealth::Partial,
            crate::search::SearchHealth::Rebuilding => SearchHealth::Rebuilding,
            crate::search::SearchHealth::Dirty => SearchHealth::Dirty,
            crate::search::SearchHealth::Failed => SearchHealth::Failed,
        },
        generation: value.generation,
        phase: value.phase.map(|phase| match phase {
            crate::search::SearchPhase::Discovering => SearchPhase::Discovering,
            crate::search::SearchPhase::Indexing => SearchPhase::Indexing,
            crate::search::SearchPhase::Committing => SearchPhase::Committing,
            crate::search::SearchPhase::Publishing => SearchPhase::Publishing,
        }),
        processed_documents: value.processed_documents,
        total_documents: value.total_documents,
        excluded_documents: value.excluded_documents,
        exclusion_reasons: SearchExclusions {
            unreadable: value.exclusion_reasons.unreadable,
            too_large: value.exclusion_reasons.too_large,
            token_limit: value.exclusion_reasons.token_limit,
            passage_limit: value.exclusion_reasons.passage_limit,
            projection_failed: value.exclusion_reasons.projection_failed,
        },
        retryable: value.retryable,
        failure_category: value.failure_category.map(|category| match category {
            crate::search::SearchFailureCategory::StorageUnavailable => {
                "storage_unavailable".to_string()
            }
            crate::search::SearchFailureCategory::IndexCorrupt => "index_corrupt".to_string(),
            crate::search::SearchFailureCategory::Unknown => "unknown".to_string(),
        }),
    }
}

fn companion_search_result(value: crate::search::SearchResult) -> SearchResult {
    SearchResult {
        document_id: value.document_id,
        title: value.title,
        identity_ref: value.identity_ref,
        identity_label: value.identity_label,
        folder_path: value.folder_path,
        modified_at: value.modified_at,
        archived: value.archived,
        immutable: value.immutable,
        match_kind: value.match_kind,
        score: value.score,
        snippet: value.snippet.map(|fragments| {
            fragments
                .into_iter()
                .map(|fragment| SnippetFragment {
                    text: fragment.text,
                    highlighted: fragment.highlighted,
                })
                .collect()
        }),
    }
}

enum OutlineRow {
    Local(String),
    Inbox {
        name: String,
        version: Option<u64>,
        index: u64,
        title: String,
        received_at: String,
    },
    Publication {
        id: String,
        version: u64,
    },
}

struct InboxRow {
    name: String,
    version: Option<u64>,
    index: u64,
    title: String,
    received_at: String,
}

struct Outline {
    ids: Vec<String>,
    inbox: Vec<InboxRow>,
    publications: Option<Vec<(String, u64)>>,
}

fn outlines() -> &'static Mutex<HashMap<String, Outline>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Outline>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
thread_local! {
    static COMPANION_IO: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

fn note_companion_outline() {
    #[cfg(test)]
    COMPANION_IO.with(|io| {
        let (outlines, published) = io.get();
        io.set((outlines + 1, published));
    });
}

fn note_companion_published() {
    #[cfg(test)]
    COMPANION_IO.with(|io| {
        let (outlines, published) = io.get();
        io.set((outlines, published + 1));
    });
}

#[cfg(test)]
fn take_companion_io() -> (u64, u64) {
    COMPANION_IO.with(|io| io.replace((0, 0)))
}

fn unavailable() -> Error {
    Error("Document is unavailable in this identity")
}

fn local_document(identity: &str, meta: crate::store::DocumentMeta) -> Document {
    Document {
        identity: identity.into(),
        source: Source::Local,
        document_id: meta.id,
        version: None,
        title: meta.title,
        modified: meta.modified,
        archived: meta.archived,
        immutable: meta.immutable,
    }
}

fn publication_document(base: Document, version: u64, html: &str) -> Document {
    let mut row = base;
    row.source = Source::Publication;
    row.version = Some(version);
    row.immutable = true;
    row.title = crate::p2p::artifact_title(html.as_bytes());
    if let Some(proof) = crate::ledger::proof::verify_presented(html.as_bytes()).entry {
        row.modified = proof.timestamp;
    }
    row
}

fn document_ids(root: &Path) -> Result<Vec<String>> {
    let documents = root.join("documents");
    if !documents.exists() {
        return Ok(Vec::new());
    }
    note_companion_outline();
    let mut ids = Vec::new();
    for entry in
        crate::library_fs::read_dir(&documents).map_err(|_| Error("Cannot list documents"))?
    {
        let entry = entry.map_err(|_| Error("Cannot list documents"))?;
        if !entry
            .file_type()
            .map_err(|_| Error("Cannot list documents"))?
            .is_dir()
        {
            continue;
        }
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        if DocumentStore::check_id(id).is_err() || !entry.path().join("meta.json").exists() {
            continue;
        }
        ids.push(id.to_string());
    }
    ids.sort();
    Ok(ids)
}

fn publication_versions(root: &Path, id: &str) -> Result<Vec<u64>> {
    let published = root.join("documents").join(id).join("published");
    match crate::library_fs::read_dir(&published) {
        Ok(entries) => {
            let mut versions = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|_| Error("Cannot list signed versions"))?;
                let Some(index) = entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_suffix(".html"))
                    .and_then(|name| name.parse::<u64>().ok())
                else {
                    continue;
                };
                versions.push(index);
            }
            versions.sort_unstable();
            Ok(versions)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(Error("Cannot list signed versions")),
    }
}

fn build_outline(root: &Path, peers: &PeerStore) -> Result<Outline> {
    let ids = document_ids(root)?;
    let mut inbox = peers.list_inbox().map_err(|_| Error("Cannot list Inbox"))?;
    inbox.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Outline {
        ids,
        inbox: inbox
            .into_iter()
            .map(|item| InboxRow {
                name: item.name,
                version: item.version,
                index: item.index,
                title: item.title,
                received_at: item.received_at,
            })
            .collect(),
        publications: None,
    })
}

fn ensure_publications(outline: &mut Outline, root: &Path) -> Result<()> {
    if outline.publications.is_some() {
        return Ok(());
    }
    let mut publications = Vec::new();
    for id in &outline.ids {
        for version in publication_versions(root, id)? {
            publications.push((id.clone(), version));
        }
    }
    publications.sort();
    outline.publications = Some(publications);
    Ok(())
}

fn page_rows(outline: &Outline, offset: usize, end: usize) -> Vec<OutlineRow> {
    let locals = outline.ids.len();
    let inbox_end = locals + outline.inbox.len();
    let mut rows = Vec::new();
    if offset < locals {
        for id in outline.ids.iter().take(end.min(locals)).skip(offset) {
            rows.push(OutlineRow::Local(id.clone()));
        }
    }
    if end > locals && offset < inbox_end {
        let from = offset.saturating_sub(locals);
        let to = end.min(inbox_end) - locals;
        for item in outline.inbox.iter().take(to).skip(from) {
            rows.push(OutlineRow::Inbox {
                name: item.name.clone(),
                version: item.version,
                index: item.index,
                title: item.title.clone(),
                received_at: item.received_at.clone(),
            });
        }
    }
    if end > inbox_end {
        let publications = outline.publications.as_deref().unwrap_or(&[]);
        let from = offset.saturating_sub(inbox_end);
        let to = end - inbox_end;
        for (id, version) in publications.iter().take(to).skip(from) {
            rows.push(OutlineRow::Publication {
                id: id.clone(),
                version: *version,
            });
        }
    }
    rows
}

fn hydrate_row(identity: &str, store: &DocumentStore, row: &OutlineRow) -> Result<Document> {
    match row {
        OutlineRow::Local(id) => {
            let meta = store.read_meta(id).map_err(|_| unavailable())?;
            Ok(local_document(identity, meta))
        }
        OutlineRow::Inbox {
            name,
            version,
            index,
            title,
            received_at,
        } => Ok(Document {
            identity: identity.into(),
            source: Source::Inbox,
            document_id: name.clone(),
            version: version.or(Some(*index)),
            title: title.clone(),
            modified: received_at.clone(),
            archived: false,
            immutable: true,
        }),
        OutlineRow::Publication { id, version } => {
            let meta = store.read_meta(id).map_err(|_| unavailable())?;
            let html = store
                .read_published(id, *version)
                .map_err(|_| Error("Cannot read signed version"))?;
            note_companion_published();
            Ok(publication_document(
                local_document(identity, meta),
                *version,
                &html,
            ))
        }
    }
}

fn document_page(
    identity: &str,
    root: &Path,
    store: &DocumentStore,
    peers: &PeerStore,
    offset: usize,
) -> Result<Response> {
    let mut cache = outlines()
        .lock()
        .map_err(|_| Error("Cannot list documents"))?;
    if offset == 0 || !cache.contains_key(identity) {
        cache.insert(identity.to_string(), build_outline(root, peers)?);
    }
    let outline = cache
        .get_mut(identity)
        .ok_or(Error("Cannot list documents"))?;
    let known = outline.ids.len() + outline.inbox.len();
    // The page that ends the local and Inbox rows must see whether a signed
    // version follows, or the last page would hide those versions.
    if offset >= known || offset.saturating_add(PAGE_SIZE) >= known {
        ensure_publications(outline, root)?;
    }
    let len = known
        + outline
            .publications
            .as_ref()
            .map(|rows| rows.len())
            .unwrap_or(0);
    if offset > len {
        return Err(Error("Document list changed; refresh it"));
    }
    let end = offset.saturating_add(PAGE_SIZE).min(len);
    let next_offset = (end < len).then_some(end);
    let rows = page_rows(outline, offset, end);
    drop(cache);
    let mut documents = Vec::with_capacity(rows.len());
    for row in &rows {
        documents.push(hydrate_row(identity, store, row)?);
    }
    Ok(Response::Documents {
        identity: identity.into(),
        documents,
        next_offset,
    })
}

fn snapshot_documents(
    identity: &str,
    root: &Path,
    store: &DocumentStore,
    peers: &PeerStore,
) -> Result<Vec<Document>> {
    let mut outline = build_outline(root, peers)?;
    ensure_publications(&mut outline, root)?;
    let len = outline.ids.len()
        + outline.inbox.len()
        + outline
            .publications
            .as_ref()
            .map(|rows| rows.len())
            .unwrap_or(0);
    page_rows(&outline, 0, len)
        .iter()
        .map(|row| hydrate_row(identity, store, row))
        .collect()
}

fn read_one(
    identity: &str,
    store: &DocumentStore,
    peers: &PeerStore,
    source: Source,
    document_id: &str,
    version: Option<u64>,
) -> Result<Response> {
    // An Inbox selector is the received file name, not a document id.
    if matches!(source, Source::Local | Source::Publication)
        && DocumentStore::check_id(document_id).is_err()
    {
        return Err(unavailable());
    }
    let (document, html) = match source {
        Source::Local => {
            if version.is_some() {
                return Err(unavailable());
            }
            let meta = store.read_meta(document_id).map_err(|_| unavailable())?;
            let html = store
                .standalone_html(document_id)
                .map_err(|_| Error("Cannot read document"))?;
            (local_document(identity, meta), html)
        }
        Source::Publication => {
            let version = version.ok_or(Error("Missing publication version"))?;
            let html = match store.read_published(document_id, version) {
                Ok(html) => html,
                Err(crate::store::StoreError::NotFound) => return Err(unavailable()),
                Err(_) => return Err(Error("Cannot read signed version")),
            };
            note_companion_published();
            let meta = store.read_meta(document_id).map_err(|_| unavailable())?;
            (
                publication_document(local_document(identity, meta), version, &html),
                html,
            )
        }
        Source::Inbox => {
            let item = peers
                .list_inbox()
                .map_err(|_| Error("Cannot list Inbox"))?
                .into_iter()
                .find(|item| item.name == document_id)
                .ok_or_else(unavailable)?;
            let stored = item.version.or(Some(item.index));
            if version != stored {
                return Err(unavailable());
            }
            let bytes = peers
                .read_inbox(document_id)
                .map_err(|_| Error("Cannot read Inbox document"))?;
            let html =
                String::from_utf8(bytes).map_err(|_| Error("Inbox document is not UTF-8"))?;
            (
                Document {
                    identity: identity.into(),
                    source: Source::Inbox,
                    document_id: item.name,
                    version: stored,
                    title: item.title,
                    modified: item.received_at,
                    archived: false,
                    immutable: true,
                },
                html,
            )
        }
    };
    if html.len() > crate::api::MAX_DOCUMENT_BYTES {
        return Err(Error("Document exceeds the companion size limit"));
    }
    Ok(Response::Content { document, html })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identities::Transport;
    #[tokio::test(flavor = "current_thread")]
    async fn ut_pap_503_complete_companion_library_projection() {
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-503
        // COUNTEREXAMPLE: the inactive identity is absent, or page two silently loses documents.
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let first = registry.current();
        let second = registry.create("Empty second identity").await.unwrap();
        for i in 0..103 {
            first
                .store
                .create(&format!("Document {i}"), "plain", "body{color:red}")
                .unwrap();
        }
        let library = DesktopLibrary(Arc::downgrade(&registry));
        let Response::Identities { identities, .. } =
            library.read(Request::Identities {}).await.unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(identities.len(), 2);
        assert!(identities
            .iter()
            .any(|p| p.fingerprint == second.fingerprint
                && p.display_name == "Empty second identity"));
        for identity in &identities {
            assert_eq!(identity.state, "established");
            assert_eq!(identity.fingerprint.len(), 64);
        }
        take_companion_io();
        let Response::Documents {
            identity,
            documents,
            next_offset,
        } = library
            .read(Request::Documents {
                identity: first.fingerprint.clone(),
                offset: 0,
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(identity, first.fingerprint);
        assert_eq!(documents.len(), 100);
        assert_eq!(next_offset, Some(100));
        for row in &documents {
            assert_eq!(row.identity, first.fingerprint);
            assert_eq!(row.source, Source::Local);
            assert!(row.document_id.starts_with(&first.fingerprint[..8]));
            assert_eq!(row.version, None);
            assert!(row.title.starts_with("Document "));
            assert!(!row.modified.is_empty());
            assert!(!row.archived);
            assert!(!row.immutable);
        }
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-503
        // COUNTEREXAMPLE: opening the first companion page reads every published HTML file.
        assert_eq!(take_companion_io(), (1, 0));
        let Response::Documents {
            documents: tail,
            next_offset,
            ..
        } = library
            .read(Request::Documents {
                identity: first.fingerprint.clone(),
                offset: 100,
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(tail.len(), 3);
        assert_eq!(next_offset, None);
        assert!(tail.iter().all(|d| !documents
            .iter()
            .any(|prior| prior.document_id == d.document_id)));
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-503
        // COUNTEREXAMPLE: the next companion page lists every document again.
        assert_eq!(take_companion_io(), (0, 0));
        let Response::Documents {
            documents,
            next_offset,
            ..
        } = library
            .read(Request::Documents {
                identity: second.fingerprint,
                offset: 0,
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert!(documents.is_empty());
        assert_eq!(next_offset, None);
        assert_eq!(registry.current().fingerprint, first.fingerprint);
        let published_on = documents_for_publication(first.as_ref());
        first
            .store
            .write_published(&published_on, 1, "<h1>Signed one</h1>")
            .unwrap();
        first
            .store
            .write_published(&published_on, 2, "<h1>Signed two</h1>")
            .unwrap();
        take_companion_io();
        let Response::Documents {
            documents: refreshed,
            next_offset,
            ..
        } = library
            .read(Request::Documents {
                identity: first.fingerprint.clone(),
                offset: 0,
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(refreshed.len(), 100);
        assert_eq!(next_offset, Some(100));
        assert!(refreshed.iter().all(|row| row.source == Source::Local));
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-503
        // COUNTEREXAMPLE: a page of ordinary documents reads signed versions that are not on that page.
        assert_eq!(take_companion_io(), (1, 0));
        let Response::Documents {
            documents: with_signed,
            next_offset,
            ..
        } = library
            .read(Request::Documents {
                identity: first.fingerprint.clone(),
                offset: 100,
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(with_signed.len(), 5);
        assert_eq!(next_offset, None);
        let signed = with_signed
            .iter()
            .filter(|row| row.source == Source::Publication)
            .map(|row| row.version)
            .collect::<Vec<_>>();
        assert_eq!(signed, [Some(1), Some(2)]);
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-503
        // COUNTEREXAMPLE: the page that reaches signed versions reads every published file in the library.
        assert_eq!(take_companion_io(), (0, 2));
    }
    fn documents_for_publication(profile: &crate::identities::IdentityRuntime) -> String {
        profile.store.list().unwrap().into_iter().next().unwrap().id
    }
    #[tokio::test(flavor = "current_thread")]
    async fn ut_pap_504_selector_refusal_and_html_preservation() {
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-504
        // COUNTEREXAMPLE: an explicit wrong identity falls back to the desktop's active document store.
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let first = registry.current();
        let meta = first
            .store
            .create("Styled document", "plain", "body{color:red}")
            .unwrap();
        first
            .store
            .update(
                &meta.id,
                None,
                Some("<h1>Saved content</h1>"),
                "body{color:red}",
                None,
            )
            .unwrap();
        let second = registry.create("Other").await.unwrap();
        for index in 0..4 {
            first
                .store
                .create(&format!("Other document {index}"), "plain", "")
                .unwrap();
        }
        first
            .store
            .write_published(&meta.id, 1, "<h1>Signed one</h1>")
            .unwrap();
        first
            .store
            .write_published(&meta.id, 2, "<h1>Signed two</h1>")
            .unwrap();
        let library = DesktopLibrary(Arc::downgrade(&registry));
        let expected = first.store.standalone_html(&meta.id).unwrap();
        take_companion_io();
        let Response::Content { document, html } = library
            .read(Request::Read {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: meta.id.clone(),
                version: None,
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(html, expected);
        assert!(html.contains("body{color:red}"));
        assert!(html.contains("Saved content"));
        assert_eq!(document.title, "Styled document");
        assert_eq!(document.identity, first.fingerprint);
        assert_eq!(document.document_id, meta.id);
        assert_eq!(document.source, Source::Local);
        assert_eq!(document.version, None);
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-504
        // COUNTEREXAMPLE: reading one working document lists the library and reads every signed version.
        assert_eq!(take_companion_io(), (0, 0));
        take_companion_io();
        let Response::Content {
            document: signed,
            html: signed_html,
        } = library
            .read(Request::Read {
                identity: first.fingerprint.clone(),
                source: Source::Publication,
                document_id: meta.id.clone(),
                version: Some(1),
            })
            .await
            .unwrap()
        else {
            panic!("wrong response")
        };
        assert_eq!(signed.source, Source::Publication);
        assert_eq!(signed.document_id, meta.id);
        assert_eq!(signed.version, Some(1));
        assert_eq!(signed_html, "<h1>Signed one</h1>");
        // CONFORMANCE: REQ-PAP-278 / UT-PAP-504
        // COUNTEREXAMPLE: reading one signed version also reads the other signed versions.
        assert_eq!(take_companion_io(), (0, 1));
        for (identity, id, version) in [
            (second.fingerprint, meta.id.clone(), None),
            (first.fingerprint.clone(), "../../node.key".into(), None),
            (first.fingerprint.clone(), meta.id.clone(), Some(99)),
        ] {
            assert!(library
                .read(Request::Read {
                    identity,
                    source: Source::Local,
                    document_id: id,
                    version
                })
                .await
                .is_err());
        }
        assert_eq!(registry.current().fingerprint, first.fingerprint);
        assert_eq!(first.store.standalone_html(&meta.id).unwrap(), expected);
    }
}
