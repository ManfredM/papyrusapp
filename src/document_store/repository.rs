//! Document-package repository, locking, CRUD, publication, and chat persistence.

use crate::library_fs as fs;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(test)]
type PackagePublicationHook = Option<Box<dyn Fn(&str)>>;
#[cfg(test)]
thread_local! { pub(crate) static PACKAGE_PUBLICATION_HOOK: std::cell::RefCell<PackagePublicationHook> = const { std::cell::RefCell::new(None) }; }

use super::history::HistoryKind;
use super::render::{extract_body, received_body, received_title, render_standalone};
use crate::store::{
    hex, now_rfc3339, valid_id, ChatTurn, Document, DocumentMeta, DocumentPedigree, PedigreeParent,
    PedigreeRoot, StoreError, VersionToken, WriteFields,
};

#[cfg(test)]
thread_local! { static SEARCH_WORK: std::cell::Cell<[usize; 3]> = const { std::cell::Cell::new([0; 3]) }; }
#[cfg(test)]
pub(crate) fn take_search_work() -> [usize; 3] {
    SEARCH_WORK.with(|work| work.replace([0; 3]))
}
#[cfg(test)]
fn count_search_work(slot: usize) {
    SEARCH_WORK.with(|work| {
        let mut counts = work.get();
        counts[slot] += 1;
        work.set(counts);
    });
}

#[derive(Debug, Clone)]
pub(crate) struct EnteredStateOp {
    pub(crate) id: String,
    pub(crate) state_op: crate::document_state::StateOperation,
    pub(crate) entered_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EnteredOutcomeStatus {
    Saved,
    Superseded,
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnteredOutcome {
    pub(crate) id: String,
    pub(crate) status: EnteredOutcomeStatus,
}

impl EnteredOutcome {
    pub(crate) fn saved(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            status: EnteredOutcomeStatus::Saved,
        }
    }
    pub(crate) fn superseded(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            status: EnteredOutcomeStatus::Superseded,
        }
    }
    pub(crate) fn refused(id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            status: EnteredOutcomeStatus::Refused(reason.into()),
        }
    }
}

pub(crate) struct EnteredWriteReport {
    pub(crate) outcomes: Vec<EnteredOutcome>,
    pub(crate) stored: bool,
    pub(crate) body_html: Option<String>,
}

pub struct DocumentStore {
    pub(super) root: PathBuf,
    pub(super) reference_lock: Mutex<()>,
    /// The full fingerprint of this node — stamped on documents at creation and
    /// the source of the id's `<node8>` prefix (REQ-PAP-044).
    node_fp: String,
    /// DET-PAP-017: serialize chat read/extend/write transactions so concurrent
    /// requests cannot overwrite one another's turns.
    chat_append_lock: Mutex<()>,
    /// DET-PAP-067: one guard per document, so read-compare-write is atomic.
    /// Without it the version check is a time-of-check/time-of-use window:
    /// two writers could both read the same base, both match, and both write.
    /// Keyed per document so unrelated documents never serialize.
    doc_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// DET-PAP-302 (issue #2305): serialize per-identity `usage-activity.json`
    /// updates (tool counters and code mode run history).
    pub(super) usage_activity_lock: Mutex<()>,
}

impl DocumentStore {
    /// REQ-PAP-278 / DET-PAP-273: a companion read must not initialize an empty profile.
    pub(crate) fn for_companion_read(root: PathBuf, node_fp: String) -> Self {
        Self {
            root,
            node_fp,
            reference_lock: Mutex::new(()),
            chat_append_lock: Mutex::new(()),
            doc_locks: Mutex::new(HashMap::new()),
            usage_activity_lock: Mutex::new(()),
        }
    }
    pub fn new(root: PathBuf, node_fp: String) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(DocumentStore {
            root,
            node_fp,
            reference_lock: Mutex::new(()),
            chat_append_lock: Mutex::new(()),
            doc_locks: Mutex::new(HashMap::new()),
            usage_activity_lock: Mutex::new(()),
        })
    }

    pub(crate) fn entry_times_dir(&self) -> PathBuf {
        if self.root.file_name() == Some(std::ffi::OsStr::new("documents")) {
            self.root
                .parent()
                .map(|parent| parent.join("entry-times"))
                .unwrap_or_else(|| self.root.join("entry-times"))
        } else {
            self.root.join("entry-times")
        }
    }

    pub(crate) fn node_fingerprint(&self) -> &str {
        &self.node_fp
    }

    /// DET-PAP-067: the guard for one document, created on first use.
    ///
    /// The map mutex is held only long enough to clone the `Arc`; the caller
    /// then holds the per-document guard across its whole read-compare-write
    /// section. Poisoning is recovered from rather than propagated: the guard
    /// protects a check-and-write *window*, not an invariant a panic could
    /// have broken — every write is temp-file-plus-rename atomic — so one
    /// panicking writer must not wedge a document against all later writes.
    ///
    /// Ordering rule (DET-PAP-067): never acquire a document guard while
    /// `chat_append_lock` is held, so the two can never deadlock.
    pub(crate) fn lock_doc(&self, id: &str) -> Arc<Mutex<()>> {
        let mut locks = self
            .doc_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(locks.entry(id.to_string()).or_default())
    }

    /// REQ-PAP-097: the document's current version token, derived from stored
    /// state.
    pub fn version_token(&self, id: &str) -> Result<VersionToken, StoreError> {
        let doc = self.read(id)?;
        Ok(VersionToken::derive(&doc.meta, &doc.body_html))
    }

    /// The package directory of one document: `<root>/<id>/` (DET-PAP-025).
    pub(crate) fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }
    /// The package directory, for first-launch seed records (DET-PAP-364).
    pub fn package_dir(&self, id: &str) -> PathBuf {
        self.dir(id)
    }
    pub(crate) fn html_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("document.html")
    }
    pub(crate) fn meta_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("meta.json")
    }
    pub(crate) fn chat_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("chat.json")
    }
    pub(crate) fn received_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("received.html")
    }

    /// Mint a node-combined id `<node8>-<rand>` (REQ-PAP-044): the first 8 hex
    /// of this node's fingerprint + 128 bits of CSPRNG hex.
    pub(crate) fn mint_id(&self) -> String {
        let node8: String = self.node_fp.chars().take(8).collect();
        let mut buf = [0u8; 16];
        getrandom::fill(&mut buf).expect("OS random number generator unavailable");
        format!("{node8}-{}", hex(&buf))
    }

    /// Crash-safe write: temp file in the same directory, then rename.
    pub(crate) fn write_atomic(&self, path: &PathBuf, contents: &str) -> io::Result<()> {
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, contents)?;
        fs::rename(&tmp, path)
    }

    pub(crate) fn check_id(id: &str) -> Result<(), StoreError> {
        if valid_id(id) {
            Ok(())
        } else {
            Err(StoreError::InvalidId)
        }
    }

    pub(crate) fn read_meta(&self, id: &str) -> Result<DocumentMeta, StoreError> {
        #[cfg(test)]
        count_search_work(1);
        let meta_path = self.meta_path(id);
        let html_path = self.html_path(id);
        match (fs::exists(&meta_path)?, fs::exists(&html_path)?) {
            (false, false) => Err(StoreError::NotFound),
            (false, true) => Err(StoreError::Corrupt(format!(
                "document '{id}' has a document.html but no meta.json"
            ))),
            (true, false) => Err(StoreError::Corrupt(format!(
                "document '{id}' has a meta.json but no document.html"
            ))),
            (true, true) => {
                let raw = fs::read_to_string(&meta_path)?;
                serde_json::from_str(&raw).map_err(|e| {
                    StoreError::Corrupt(format!("unreadable metadata for '{id}': {e}"))
                })
            }
        }
    }

    /// Read metadata without racing an in-flight `create` or `write_document` publication
    /// between `document.html` and `meta.json` (REQ-PAP-360 / DET-PAP-353, issue #2397).
    pub(crate) fn read_meta_published(&self, id: &str) -> Result<DocumentMeta, StoreError> {
        match self.read_meta(id) {
            Err(StoreError::Corrupt(_)) => {
                let guard = self.lock_doc(id);
                let _guard = guard.lock().unwrap_or_else(PoisonError::into_inner);
                self.read_meta(id)
            }
            other => other,
        }
    }

    pub(crate) fn write_document(
        &self,
        meta: &DocumentMeta,
        body_html: &str,
        design_css: &str,
    ) -> Result<(), StoreError> {
        fs::create_dir_all(self.dir(&meta.id))?;
        let meta_json = serde_json::to_string_pretty(meta)
            .map_err(|e| StoreError::Corrupt(format!("metadata serialization failed: {e}")))?;
        // DET-PAP-138: every write passes through here, so this is where a
        // document acquires durable passage anchors — including one that never
        // went through the editing toolset, such as an imported or received
        // body. Existing anchors are kept byte-identical, so a received copy
        // keeps the anchors its author minted, which is what lets a comment
        // written against it resolve in the author's own document.
        let previous = self
            .read(&meta.id)
            .map(|doc| doc.body_html)
            .unwrap_or_default();
        let body_html = crate::tools::anchor_preserving(&previous, body_html);
        self.write_atomic(
            &self.html_path(&meta.id),
            &render_standalone(meta, &body_html, design_css),
        )?;
        #[cfg(test)]
        PACKAGE_PUBLICATION_HOOK.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook(&meta.id);
            }
        });
        self.write_atomic(&self.meta_path(&meta.id), &meta_json)?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<DocumentMeta>, StoreError> {
        #[cfg(test)]
        count_search_work(0);
        let mut metas = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue; // only package directories are documents
            }
            let name = entry.file_name();
            let Some(id) = name.to_str() else { continue };
            // REQ-PAP-034 / DET-PAP-006: interrupted physical deletion is
            // retryable cleanup, never a readable partially removed source.
            if id.starts_with(".deleting-") {
                continue;
            }
            // A directory without a meta.json is not a document — skip it.
            if !self.meta_path(id).exists() {
                continue;
            }
            metas.push(self.read_meta(id)?);
        }
        metas.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.id.cmp(&b.id)));
        Ok(metas)
    }

    /// Create a new empty document with a freshly minted node-combined id
    /// (REQ-PAP-044); the id never collides in practice, and never overwrites.
    pub fn create(
        &self,
        title: &str,
        design: &str,
        design_css: &str,
    ) -> Result<DocumentMeta, StoreError> {
        let mut id = self.mint_id();
        while self.dir(&id).exists() {
            id = self.mint_id(); // re-mint on the astronomically unlikely collision
        }
        let now = now_rfc3339();
        let meta = DocumentMeta {
            handovers: Vec::new(),
            inherited_locks: Vec::new(),
            id,
            node: self.node_fp.clone(),
            title: title.to_string(),
            design: design.to_string(),
            created: now.clone(),
            modified: now,
            archived: false,
            immutable: false,
            pedigree: None,
            waiting_drop: None,
            returned_drop: None,
        };
        // REQ-PAP-360 / DET-PAP-353: background readers await the complete new package.
        let publication = self.lock_doc(&meta.id);
        let _publication = publication.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_document(&meta, "", design_css)?;
        Ok(meta)
    }

    pub fn read(&self, id: &str) -> Result<Document, StoreError> {
        Self::check_id(id)?;
        let meta = self.read_meta(id)?;
        let standalone = fs::read_to_string(self.html_path(id))?;
        let body_html = extract_body(&standalone)?.to_string();
        let source_html = if meta.immutable {
            Some(fs::read_to_string(self.received_path(id)).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    StoreError::Corrupt(format!("immutable document '{id}' has no received.html"))
                } else {
                    StoreError::Io(error)
                }
            })?)
        } else {
            None
        };
        Ok(Document {
            meta,
            body_html,
            source_html,
        })
    }

    /// REQ-PAP-304: search reads authoritative HTML without a file-size ceiling.
    /// Canonical text projection excludes scripts, styles and image payloads.
    /// Immutable documents do not require their separate received artifact here.
    pub(crate) fn read_body_for_search(&self, id: &str) -> Result<String, StoreError> {
        #[cfg(test)]
        count_search_work(2);
        Self::check_id(id)?;
        let standalone = fs::read_to_string(self.html_path(id))?;
        Ok(extract_body(&standalone)?.to_string())
    }

    pub(crate) fn ensure_mutable(&self, id: &str) -> Result<(), StoreError> {
        let meta = self.read_meta(id)?;
        if meta.immutable {
            Err(StoreError::Immutable(id.to_string()))
        } else {
            Ok(())
        }
    }

    pub(crate) fn ensure_editable(&self, id: &str) -> Result<(), StoreError> {
        let meta = self.read_meta(id)?;
        if meta.immutable {
            Err(StoreError::Immutable(id.to_string()))
        } else if meta.waiting_drop.is_some() {
            Err(StoreError::WaitingForDrop(id.to_string()))
        } else {
            Ok(())
        }
    }

    pub(crate) fn verify_clone_locks(
        current: &Document,
        candidate_body: &str,
    ) -> Result<Vec<crate::reader_access::InheritedLock>, StoreError> {
        if current.meta.inherited_locks.is_empty() {
            return Ok(Vec::new());
        }
        let anchored = crate::tools::anchor_preserving(&current.body_html, candidate_body);
        crate::reader_access::verify_inherited_locks(&anchored, &current.meta.inherited_locks)
            .map_err(StoreError::LockedContent)
    }

    /// REQ-PAP-077 / DET-PAP-047: preserve a verified received artifact as one
    /// deduplicated immutable library package.
    pub fn import_received(
        &self,
        artifact: &[u8],
        design: &str,
        design_css: &str,
    ) -> Result<DocumentMeta, StoreError> {
        let presented = crate::ledger::proof::verify_presented(artifact);
        if presented.verdict != crate::ledger::proof::Verdict::Verified {
            return Err(StoreError::Corrupt(format!(
                "received import is {}: {}",
                format!("{:?}", presented.verdict).to_ascii_lowercase(),
                presented.detail
            )));
        }
        let artifact_text = std::str::from_utf8(artifact)
            .map_err(|_| StoreError::Corrupt("received artifact is not UTF-8".into()))?;
        crate::portable_references::parse(artifact_text)?;
        let _import_guard = self.lock_doc("received-import");
        let _import_guard = _import_guard.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = presented.entry.expect("verified proof has an entry");
        // REQ-PAP-394: a version from a later maintainer stays on its line.
        let line = crate::handover::artifact_line(artifact_text, &entry.document_id, &entry.author);
        let root = PedigreeRoot {
            line,
            node: entry.author.clone(),
            document_id: entry.document_id.clone(),
            version: Some(entry.display_version()),
            content_hash: entry.content_hash.clone(),
        };
        if let Some(existing) = self.existing_receipt(&root)? {
            let saved = fs::read(self.received_path(&existing.id))?;
            if saved != artifact {
                return Err(StoreError::Corrupt(
                    "existing received artifact differs from delivery".into(),
                ));
            }
            self.register_received_references(&existing.id)?;
            if existing.archived {
                return self.set_archived(&existing.id, false, None);
            }
            return Ok(existing);
        }

        let artifact_text = std::str::from_utf8(artifact)
            .map_err(|_| StoreError::Corrupt("received artifact is not UTF-8".into()))?;
        let canonical = crate::ledger::proof::strip(artifact_text)
            .map_err(|error| StoreError::Corrupt(error.to_string()))?
            .ok_or_else(|| StoreError::Corrupt("received artifact is unsigned".into()))?
            .0;
        let authored = crate::share::authored_html(&crate::portable_references::strip(&canonical)?);
        let body_html = received_body(&authored);
        let title = received_title(&authored).unwrap_or_else(|| entry.document_id.clone());
        // Stable local receipt address makes an interrupted import retry converge without a library scan.
        // The public document identity remains the proof's original ID and full author.
        let receipt_key = crate::ledger::content_hash(
            serde_json::to_string(&root)
                .map_err(|e| StoreError::Corrupt(e.to_string()))?
                .as_bytes(),
        );
        let id = format!("{}-{}", &self.node_fp[..8], &receipt_key[..32]);
        if self.meta_path(&id).exists() {
            let prior = self.read_meta(&id)?;
            if !prior.immutable || !prior.pedigree.as_ref().is_some_and(|p| p.root == root) {
                return Err(StoreError::Corrupt("receipt address collision".into()));
            }
        }
        let now = now_rfc3339();
        let meta = DocumentMeta {
            handovers: Vec::new(),
            inherited_locks: Vec::new(),
            id,
            node: entry.author,
            title,
            design: design.to_string(),
            created: now.clone(),
            modified: now.clone(),
            archived: false,
            immutable: true,
            pedigree: Some(DocumentPedigree {
                schema: 1,
                relation: "received".into(),
                parent: None,
                root,
                recorded_at: now,
            }),
            waiting_drop: None,
            returned_drop: None,
        };
        // The same destination lock covers metadata, frozen receipt and reference authority.
        let publication = self.lock_doc(&meta.id);
        let _publication = publication.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_document(&meta, &body_html, design_css)?;
        if let Err(error) = self.write_atomic(&self.received_path(&meta.id), artifact_text) {
            let _ = fs::remove_dir_all(self.dir(&meta.id));
            return Err(StoreError::Io(error));
        }
        self.register_received_references(&meta.id)?;
        Ok(meta)
    }

    /// Clone any library package into independent editable work while retaining
    /// both the direct parent edge and stable root origin.
    pub fn clone_document(
        &self,
        source_id: &str,
        design_css: &str,
    ) -> Result<DocumentMeta, StoreError> {
        self.clone_document_to(source_id, design_css, self)
    }

    /// REQ-PAP-356 / DET-PAP-349: the same pedigree owner may prepare outside
    /// the visible library before a durable operation journal names the new ID.
    pub(crate) fn clone_document_to(
        &self,
        source_id: &str,
        design_css: &str,
        destination: &DocumentStore,
    ) -> Result<DocumentMeta, StoreError> {
        let source = self.read(source_id)?;
        let snapshot_bytes = source
            .source_html
            .as_deref()
            .map(str::as_bytes)
            .unwrap_or(source.body_html.as_bytes());
        let snapshot_hash = crate::ledger::content_hash(snapshot_bytes);
        let parent = PedigreeParent {
            document_id: source.meta.id.clone(),
            node: source.meta.node.clone(),
            title: source.meta.title.clone(),
            content_hash: snapshot_hash.clone(),
        };
        let root = source
            .meta
            .pedigree
            .as_ref()
            .map(|pedigree| pedigree.root.clone())
            .unwrap_or(PedigreeRoot {
                line: None,
                node: source.meta.node.clone(),
                document_id: source.meta.id.clone(),
                version: None,
                content_hash: snapshot_hash,
            });
        let mut id = destination.mint_id();
        while destination.dir(&id).exists() {
            id = destination.mint_id();
        }
        let now = now_rfc3339();
        // DET-PAP-162 / REQ-PAP-174: an editable derivative contains authored
        // content, not deterministic runtime/banner/provenance transport chrome.
        // Received import already normalizes current artifacts; doing it again
        // here is deliberately idempotent and repairs legacy/imported bodies in
        // which that transport layer survived into the editable source.
        // REQ-PAP-077 / REQ-PAP-383 (issues #951, #1960): anchor first so every
        // inherited lock captures the durable anchor written to disk.
        let authored_body = crate::tools::anchor(&crate::share::authored_html(&source.body_html));
        let inherited_locks = crate::reader_access::extract_inherited_locks(
            &authored_body,
            &source.meta.inherited_locks,
        );
        let meta = DocumentMeta {
            handovers: Vec::new(),
            inherited_locks,
            id,
            node: destination.node_fp.clone(),
            title: format!("Copy of {}", source.meta.title),
            design: source.meta.design,
            created: now.clone(),
            modified: now.clone(),
            archived: false,
            immutable: false,
            pedigree: Some(DocumentPedigree {
                schema: 1,
                relation: "clone".into(),
                parent: Some(parent),
                root,
                recorded_at: now,
            }),
            waiting_drop: None,
            returned_drop: None,
        };
        let publication = destination.lock_doc(&meta.id);
        let _publication = publication.lock().unwrap_or_else(PoisonError::into_inner);
        destination.write_document(&meta, &authored_body, design_css)?;
        Ok(meta)
    }

    /// REQ-PAP-453 (issue #2104): clone a template for a per-recipient fill-in drop,
    /// tracing pedigree back to the exact frozen source template version.
    pub fn clone_for_drop(
        &self,
        source_id: &str,
        title: &str,
        source_version: u64,
        source_content_hash: &str,
        design_css: &str,
    ) -> Result<DocumentMeta, StoreError> {
        Self::check_id(source_id)?;
        let source = self.read(source_id)?;
        if source.meta.immutable {
            return Err(StoreError::Immutable(source_id.to_string()));
        }
        if source.meta.waiting_drop.is_some() {
            return Err(StoreError::WaitingForDrop(source_id.to_string()));
        }
        let parent = PedigreeParent {
            document_id: source.meta.id.clone(),
            node: source.meta.node.clone(),
            title: source.meta.title.clone(),
            content_hash: source_content_hash.to_string(),
        };
        let root = PedigreeRoot {
            line: None,
            node: source.meta.node.clone(),
            document_id: source.meta.id.clone(),
            version: Some(source_version),
            content_hash: source_content_hash.to_string(),
        };
        let mut id = self.mint_id();
        while self.dir(&id).exists() {
            id = self.mint_id();
        }
        let now = now_rfc3339();
        let authored_body = crate::tools::anchor(&crate::share::authored_html(&source.body_html));
        let inherited_locks = crate::reader_access::extract_inherited_locks(
            &authored_body,
            &source.meta.inherited_locks,
        );
        let meta = DocumentMeta {
            handovers: Vec::new(),
            inherited_locks,
            id,
            node: self.node_fp.clone(),
            title: title.to_string(),
            design: source.meta.design,
            created: now.clone(),
            modified: now.clone(),
            archived: false,
            immutable: false,
            pedigree: Some(DocumentPedigree {
                schema: 1,
                relation: "fill_in_copy".into(),
                parent: Some(parent),
                root,
                recorded_at: now,
            }),
            waiting_drop: None,
            returned_drop: None,
        };
        let publication = self.lock_doc(&meta.id);
        let _publication = publication.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_document(&meta, &authored_body, design_css)?;
        Ok(meta)
    }

    /// REQ-PAP-453 (issue #2104): set or clear the waiting-drop read-only lock on an authored clone.
    pub fn set_waiting_drop(
        &self,
        id: &str,
        wait: Option<super::model::DocumentDropWait>,
    ) -> Result<DocumentMeta, StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        let mut meta = self.read_meta(id)?;
        if meta.immutable {
            return Err(StoreError::Immutable(id.to_string()));
        }
        meta.waiting_drop = wait;
        let meta_json = serde_json::to_string_pretty(&meta)
            .map_err(|e| StoreError::Corrupt(format!("metadata serialization failed: {e}")))?;
        self.write_atomic(&self.meta_path(id), &meta_json)?;
        Ok(meta)
    }

    /// REQ-PAP-453 (issue #2104): apply a validated fill-in return cleanly onto its cloned
    /// document, clear `waiting_drop`, record `returned_drop`, and persist state + HTML.
    pub(crate) fn apply_drop_return(
        &self,
        id: &str,
        full_edit_body_html: Option<&str>,
        text_entries: &std::collections::BTreeMap<String, String>,
        state_ops: &[crate::document_state::StateOperation],
        design_css: &str,
        return_meta: super::model::DocumentDropReturn,
    ) -> Result<DocumentMeta, StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        if current.meta.immutable {
            return Err(StoreError::Immutable(id.to_string()));
        }

        let mut next_body = if let Some(guest_body) = full_edit_body_html {
            let mut combined = crate::tools::anchor_preserving(&current.body_html, guest_body);
            // Re-attach the author's own non-state scripts from the signed waiting version so
            // interactive forms keep working on Desktop without ever running guest script bytes.
            for script in extract_author_scripts(&current.body_html) {
                combined.push('\n');
                combined.push_str(&script);
            }
            combined
        } else {
            crate::drops::apply_open_text_entries(&current.body_html, text_entries)
        };

        if !state_ops.is_empty() {
            let authoritative = match crate::tools::state_json(&current.body_html) {
                Some(raw) => serde_json::from_str::<serde_json::Value>(&raw).map_err(|error| {
                    StoreError::InvalidState(format!("stored JSON cannot be parsed: {error}"))
                })?,
                None => serde_json::json!({}),
            };
            let next_state = crate::document_state::apply_operations(&authoritative, state_ops)
                .map_err(StoreError::InvalidState)?;
            let json = serde_json::to_string(&next_state).map_err(|error| {
                StoreError::InvalidState(format!("updated JSON cannot be serialized: {error}"))
            })?;
            next_body = crate::tools::set_state_json(&next_body, &json);
        } else if full_edit_body_html.is_some() {
            if let (None, Some(saved)) = (
                crate::tools::state_json(&next_body),
                crate::tools::state_json(&current.body_html),
            ) {
                next_body = crate::tools::set_state_json(&next_body, &saved);
            }
        }

        let mut meta = current.meta.clone();
        meta.waiting_drop = None;
        meta.returned_drop = Some(return_meta);
        meta.archived = false;
        meta.modified = now_rfc3339();
        if !current.meta.inherited_locks.is_empty() {
            meta.inherited_locks = Self::verify_clone_locks(&current, &next_body)?;
        }
        let updated = self.commit_history_change_locked(
            &current,
            meta,
            &next_body,
            design_css,
            HistoryKind::Direct,
        )?;
        if !state_ops.is_empty() {
            let entry_dir = self.entry_times_dir();
            let mut times = crate::document_state::entered::load_file(&entry_dir, id);
            let now = crate::document_state::entered::now_ms();
            for operation in state_ops {
                times.record(operation.path(), now, None);
            }
            crate::document_state::entered::save_file(&entry_dir, id, &times)?;
        }
        Ok(updated)
    }

    /// REQ-PAP-453 (issue #2104): dismiss the return banner metadata without modifying the document.
    pub fn dismiss_drop_return_notice(&self, id: &str) -> Result<DocumentMeta, StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        let mut meta = self.read_meta(id)?;
        if let Some(ref mut ret) = meta.returned_drop {
            if !ret.dismissed {
                ret.dismissed = true;
                let meta_json = serde_json::to_string_pretty(&meta).map_err(|e| {
                    StoreError::Corrupt(format!("metadata serialization failed: {e}"))
                })?;
                self.write_atomic(&self.meta_path(id), &meta_json)?;
            }
        }
        Ok(meta)
    }

    /// The exact standalone HTML bytes on disk. Note this is **not** what the
    /// integrity ledger signs: the signed artifact is `share::canonical_html`
    /// of these bytes, frozen at publish time (DD-031, REQ-PAP-052).
    pub fn standalone_html(&self, id: &str) -> Result<String, StoreError> {
        Self::check_id(id)?;
        self.read_meta(id)?; // consistent NotFound/Corrupt semantics
        Ok(fs::read_to_string(self.html_path(id))?)
    }

    /// DET-PAP-006: assemble standalone HTML from the stored body and the
    /// CSS that currently belongs to `meta.design`. Write `document.html`
    /// when the assembly differs so the working copy and the signed bytes
    /// agree (REQ-PAP-008).
    pub fn standalone_with_design_css(
        &self,
        id: &str,
        design_css: &str,
    ) -> Result<String, StoreError> {
        Self::check_id(id)?;
        self.ensure_mutable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.read(id)?;
        let assembled = render_standalone(&current.meta, &current.body_html, design_css);
        let path = self.html_path(id);
        let existing = fs::read_to_string(&path)?;
        if existing != assembled {
            self.write_atomic(&path, &assembled)?;
        }
        Ok(assembled)
    }

    /// DET-PAP-178 / REQ-PAP-197: capture the exact standalone bytes only if
    /// every writable field still matches the confirmation's revision. The
    /// comparison and read share the document lock, so a successful result is
    /// one immutable snapshot ready for signing rather than a check followed by
    /// a second, raceable read.
    pub fn standalone_html_if_version(
        &self,
        id: &str,
        expected: &VersionToken,
    ) -> Result<String, StoreError> {
        Self::check_id(id)?;
        self.ensure_mutable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.read(id)?;
        let token = VersionToken::derive(&current.meta, &current.body_html);
        if &token != expected {
            return Err(StoreError::VersionMismatch {
                current: Box::new(token),
            });
        }
        Ok(fs::read_to_string(self.html_path(id))?)
    }

    /// `<root>/<id>/published/<index>.html` — a frozen, signed artifact
    /// (DET-PAP-028). `index` is a ledger entry index, never user input.
    pub fn published_path(&self, id: &str, index: u64) -> Result<PathBuf, StoreError> {
        Self::check_id(id)?;
        Ok(self.dir(id).join("published").join(format!("{index}.html")))
    }

    /// Read a frozen artifact. `NotFound` when that version was never written.
    pub fn read_published(&self, id: &str, index: u64) -> Result<String, StoreError> {
        let path = self.published_path(id, index)?;
        match fs::read_to_string(&path) {
            Ok(s) => Ok(s),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(StoreError::NotFound),
            Err(e) => Err(StoreError::Io(e)),
        }
    }

    /// Write a frozen artifact **once** (REQ-PAP-052). An existing artifact at
    /// `index` is an error, never an overwrite: a published version is a fact,
    /// and rewriting it would leave a signature describing bytes that no longer
    /// exist — indistinguishable, to every recipient, from tampering.
    pub fn write_published(
        &self,
        id: &str,
        index: u64,
        bytes: &str,
    ) -> Result<PathBuf, StoreError> {
        let path = self.published_path(id, index)?;
        if path.exists() {
            return Err(StoreError::Corrupt(format!(
                "published artifact {index} for '{id}' already exists; publication is write-once"
            )));
        }
        fs::create_dir_all(path.parent().expect("published path always has a parent"))?;
        // Deliberately not `write_atomic`: that renames over an existing file,
        // which is exactly the overwrite this method exists to prevent.
        fs::write(&path, bytes)?;
        Ok(path)
    }

    /// REQ-PAP-098: update the title and/or body, refusing when a field this
    /// call writes changed since `expected` was taken.
    ///
    /// `expected: None` skips the comparison and exists only for creation and
    /// import paths, which write no pre-existing state.
    pub fn update(
        &self,
        id: &str,
        title: Option<&str>,
        body_html: Option<&str>,
        design_css: &str,
        expected: Option<&VersionToken>,
    ) -> Result<DocumentMeta, StoreError> {
        self.update_with_history_kind(
            id,
            title,
            body_html,
            design_css,
            expected,
            HistoryKind::Direct,
        )
    }

    pub fn update_with_history_kind(
        &self,
        id: &str,
        title: Option<&str>,
        body_html: Option<&str>,
        design_css: &str,
        expected: Option<&VersionToken>,
        kind: HistoryKind,
    ) -> Result<DocumentMeta, StoreError> {
        self.update_with_css_resolver(id, title, body_html, expected, kind, |_| {
            Ok(design_css.to_string())
        })
    }

    /// DET-PAP-006: title/body writes resolve CSS for the design name stored
    /// at commit time, after the document lock, so a concurrent design apply
    /// cannot leave the new name with the previous rules (REQ-PAP-008).
    pub fn update_with_css_resolver<F>(
        &self,
        id: &str,
        title: Option<&str>,
        body_html: Option<&str>,
        expected: Option<&VersionToken>,
        kind: HistoryKind,
        resolve_design_css: F,
    ) -> Result<DocumentMeta, StoreError>
    where
        F: FnMut(&str) -> Result<String, StoreError>,
    {
        self.update_with_design_and_kind(
            id,
            title,
            body_html,
            expected,
            (None, kind),
            resolve_design_css,
        )
    }

    /// DET-PAP-157 (DD-122): the same write with a design chosen in dialog
    /// riding along — one atomic write, one version check, one modified stamp,
    /// so a turn's design swap and its body edits land as one visible act.
    pub fn update_with_design(
        &self,
        id: &str,
        title: Option<&str>,
        body_html: Option<&str>,
        design_css: &str,
        design: Option<&str>,
        expected: Option<&VersionToken>,
    ) -> Result<DocumentMeta, StoreError> {
        self.update_with_design_and_kind(
            id,
            title,
            body_html,
            expected,
            (design, HistoryKind::Direct),
            |_| Ok(design_css.to_string()),
        )
    }

    /// DET-PAP-161 / REQ-PAP-176: merge an ordered partial-state batch against
    /// authoritative state inside the same per-document critical section that
    /// checks its expected revision and commits history.
    pub(crate) fn update_state<F>(
        &self,
        id: &str,
        operations: &[crate::document_state::StateOperation],
        expected: &VersionToken,
        mut resolve_design_css: F,
    ) -> Result<(DocumentMeta, serde_json::Value, String), StoreError>
    where
        F: FnMut(&str) -> Result<String, StoreError>,
    {
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        self.refuse_if_changed(
            &current,
            WriteFields::TitleBody {
                title: false,
                body: true,
            },
            expected,
        )?;

        let authoritative = match crate::tools::state_json(&current.body_html) {
            Some(raw) => serde_json::from_str::<serde_json::Value>(&raw).map_err(|error| {
                StoreError::InvalidState(format!("stored JSON cannot be parsed: {error}"))
            })?,
            None => serde_json::json!({}),
        };
        let next = crate::document_state::apply_operations(&authoritative, operations)
            .map_err(StoreError::InvalidState)?;
        let json = serde_json::to_string(&next).map_err(|error| {
            StoreError::InvalidState(format!("updated JSON cannot be serialized: {error}"))
        })?;
        let body = crate::tools::set_state_json(&current.body_html, &json);
        // DET-PAP-161 (issue #1282): state has the room the document leaves,
        // measured as stored — after the `<` escape — on the produced body.
        // Like every write (DET-PAP-008), one that grows nothing is admitted.
        if body.len() > crate::store::MAX_DOCUMENT_BYTES && body.len() > current.body_html.len() {
            let stored = crate::tools::state_json(&body).map_or(0, |raw| raw.len());
            return Err(StoreError::StateTooLarge {
                actual: stored,
                available: crate::store::MAX_DOCUMENT_BYTES
                    .saturating_sub(body.len().saturating_sub(stored)),
            });
        }
        let design_css = resolve_design_css(&current.meta.design)?;
        let meta = self.commit_history_change_locked(
            &current,
            current.meta.clone(),
            &body,
            &design_css,
            HistoryKind::State,
        )?;
        let entry_dir = self.entry_times_dir();
        let mut times = crate::document_state::entered::load_file(&entry_dir, id);
        let now = crate::document_state::entered::now_ms();
        for operation in operations {
            times.record(operation.path(), now, None);
        }
        crate::document_state::entered::save_file(&entry_dir, id, &times)?;
        Ok((meta, next, body))
    }

    /// REQ-PAP-432 / DET-PAP-445 (issue #1739): apply a companion entry batch
    /// per operation inside the per-document guard, ordered by entry age.
    #[expect(dead_code)]
    pub(crate) fn update_state_entered(
        &self,
        id: &str,
        received_ms: u64,
        sent_ms: u64,
        ops: &[EnteredStateOp],
    ) -> Result<EnteredWriteReport, StoreError> {
        self.update_state_entered_with_hook(id, received_ms, sent_ms, ops, || {})
    }

    /// REQ-PAP-432 / DET-PAP-445 (issues #1739, #2027): apply a companion entry
    /// batch inside the per-document guard, running `on_committed` before the
    /// lock releases when the batch stored changes.
    pub(crate) fn update_state_entered_with_hook<F>(
        &self,
        id: &str,
        received_ms: u64,
        sent_ms: u64,
        ops: &[EnteredStateOp],
        on_committed: F,
    ) -> Result<EnteredWriteReport, StoreError>
    where
        F: FnOnce(),
    {
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        let standalone_before = self.standalone_html(id)?;
        let entry_dir = self.entry_times_dir();
        let mut times = crate::document_state::entered::load_file(&entry_dir, id);
        let mut working_state = match crate::tools::state_json(&current.body_html) {
            Some(raw) => serde_json::from_str::<serde_json::Value>(&raw).map_err(|error| {
                StoreError::InvalidState(format!("stored JSON cannot be parsed: {error}"))
            })?,
            None => serde_json::json!({}),
        };
        let mut working_body = current.body_html.clone();
        let mut any_applied = false;
        let mut outcomes = Vec::with_capacity(ops.len());
        for op in ops {
            let placed = crate::document_state::entered::place(received_ms, sent_ms, op.entered_ms);
            match times.decide(op.state_op.path(), placed, Some(&op.id)) {
                crate::document_state::entered::Decision::Replay => {
                    outcomes.push(EnteredOutcome::saved(&op.id));
                }
                crate::document_state::entered::Decision::Superseded => {
                    outcomes.push(EnteredOutcome::superseded(&op.id));
                }
                crate::document_state::entered::Decision::Apply => {
                    let candidate_state =
                        match crate::document_state::apply_one(&working_state, &op.state_op) {
                            Ok(next) => next,
                            Err(reason) => {
                                outcomes.push(EnteredOutcome::refused(&op.id, reason));
                                continue;
                            }
                        };
                    let json = match serde_json::to_string(&candidate_state) {
                        Ok(json) => json,
                        Err(error) => {
                            outcomes.push(EnteredOutcome::refused(
                                &op.id,
                                format!("updated JSON cannot be serialized: {error}"),
                            ));
                            continue;
                        }
                    };
                    let candidate_body = crate::tools::set_state_json(&working_body, &json);
                    if candidate_body.len() > crate::store::MAX_DOCUMENT_BYTES
                        && candidate_body.len() > current.body_html.len()
                    {
                        let stored =
                            crate::tools::state_json(&candidate_body).map_or(0, |raw| raw.len());
                        let err = StoreError::StateTooLarge {
                            actual: stored,
                            available: crate::store::MAX_DOCUMENT_BYTES
                                .saturating_sub(candidate_body.len().saturating_sub(stored)),
                        };
                        outcomes.push(EnteredOutcome::refused(&op.id, err.to_string()));
                        continue;
                    }
                    working_state = candidate_state;
                    working_body = candidate_body;
                    times.record(op.state_op.path(), placed, Some(op.id.clone()));
                    any_applied = true;
                    outcomes.push(EnteredOutcome::saved(&op.id));
                }
            }
        }
        if any_applied {
            self.commit_state_change_locked(&current, &standalone_before, &working_body)?;
            crate::document_state::entered::save_file(&entry_dir, id, &times)?;
            on_committed();
            Ok(EnteredWriteReport {
                outcomes,
                stored: true,
                body_html: Some(working_body),
            })
        } else {
            Ok(EnteredWriteReport {
                outcomes,
                stored: false,
                body_html: None,
            })
        }
    }

    /// REQ-PAP-177 / DET-PAP-161 (issue #378): empty the document's entered
    /// values — the explicit act a whole-document rewrite deliberately is not.
    /// Removes only the declared state element, under the same guard and
    /// version check as a state write, as one ordinary history step.
    pub(crate) fn clear_state<F>(
        &self,
        id: &str,
        expected: &VersionToken,
        mut resolve_design_css: F,
    ) -> Result<(DocumentMeta, String), StoreError>
    where
        F: FnMut(&str) -> Result<String, StoreError>,
    {
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        self.refuse_if_changed(
            &current,
            WriteFields::TitleBody {
                title: false,
                body: true,
            },
            expected,
        )?;
        if crate::tools::state_json(&current.body_html).is_none() {
            return Err(StoreError::InvalidState(
                "the document holds no entered values".to_string(),
            ));
        }
        let body = crate::tools::strip_state(&current.body_html);
        let design_css = resolve_design_css(&current.meta.design)?;
        let meta = self.commit_history_change_locked(
            &current,
            current.meta.clone(),
            &body,
            &design_css,
            HistoryKind::StateCleared,
        )?;
        let entry_dir = self.entry_times_dir();
        let mut times = crate::document_state::entered::load_file(&entry_dir, id);
        times.raise_floor(crate::document_state::entered::now_ms());
        crate::document_state::entered::save_file(&entry_dir, id, &times)?;
        Ok((meta, body))
    }

    fn update_with_design_and_kind<F>(
        &self,
        id: &str,
        title: Option<&str>,
        body_html: Option<&str>,
        expected: Option<&VersionToken>,
        design_and_kind: (Option<&str>, HistoryKind),
        mut resolve_design_css: F,
    ) -> Result<DocumentMeta, StoreError>
    where
        F: FnMut(&str) -> Result<String, StoreError>,
    {
        let (design, kind) = design_and_kind;
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        if let Some(expected) = expected {
            let fields = WriteFields::TitleBody {
                title: title.is_some(),
                body: body_html.is_some(),
            };
            self.refuse_if_changed(&current, fields, expected)?;
        }
        let mut meta = current.meta.clone();
        if let Some(t) = title {
            meta.title = t.to_string();
        }
        if let Some(design) = design {
            meta.design = design.to_string();
        }
        meta.modified = now_rfc3339();
        let design_css = resolve_design_css(&meta.design)?;
        // DET-PAP-162: a body replacing an existing one keeps the reader's
        // saved state when it brings none of its own. This sits here rather
        // than only in `tools::apply` because the whole-document authoring
        // path (DD-007's marker extraction) hands us a complete regenerated
        // body without going through `apply` at all — and a model that has
        // rewritten the document from scratch is exactly the writer most
        // likely to arrive without a state element. A body that carries its
        // own state keeps it, which is what leaves an explicit discard
        // expressible. Import/clone/received writes go through
        // `write_document` directly and are deliberately untouched: there the
        // incoming document is the truth.
        let carried = body_html.map(|body| {
            match (
                crate::tools::state_json(body),
                crate::tools::state_json(&current.body_html),
            ) {
                (None, Some(saved)) => {
                    std::borrow::Cow::Owned(crate::tools::set_state_json(body, &saved))
                }
                _ => std::borrow::Cow::Borrowed(body),
            }
        });
        let body = carried.as_deref().unwrap_or(&current.body_html);
        if body_html.is_some() && !current.meta.inherited_locks.is_empty() {
            meta.inherited_locks = Self::verify_clone_locks(&current, body)?;
        }
        self.commit_history_change_locked(&current, meta, body, &design_css, kind)
    }

    /// DET-PAP-170 / REQ-PAP-190: commit a complete dialog working copy while
    /// carrying the current declared state across a state-only concurrent
    /// write. Any other body change remains a refusal.
    pub fn update_from_turn<F>(
        &self,
        id: &str,
        base_body: &str,
        body_html: &str,
        design: Option<&str>,
        expected: &VersionToken,
        resolve_design_css: F,
    ) -> Result<DocumentMeta, StoreError>
    where
        F: FnOnce(&str) -> Result<String, StoreError>,
    {
        self.update_from_turn_with_kind(
            id,
            base_body,
            body_html,
            (design, HistoryKind::Assistant),
            expected,
            resolve_design_css,
        )
    }

    pub fn update_from_turn_with_kind<F>(
        &self,
        id: &str,
        base_body: &str,
        body_html: &str,
        design_and_kind: (Option<&str>, HistoryKind),
        expected: &VersionToken,
        resolve_design_css: F,
    ) -> Result<DocumentMeta, StoreError>
    where
        F: FnOnce(&str) -> Result<String, StoreError>,
    {
        self.update_turn_guarded(
            id,
            base_body,
            body_html,
            design_and_kind,
            expected,
            None,
            resolve_design_css,
        )
    }

    /// REQ-PAP-362 / DET-PAP-355: approval and exact freshness share the writer lock.
    pub fn update_from_parallel_turn<F>(
        &self,
        id: &str,
        base_body: &str,
        body_html: &str,
        expected: &VersionToken,
        scope: &crate::parallel_passages::CapturedParallelScope,
        resolve_design_css: F,
    ) -> Result<DocumentMeta, StoreError>
    where
        F: FnOnce(&str) -> Result<String, StoreError>,
    {
        self.update_turn_guarded(
            id,
            base_body,
            body_html,
            (None, HistoryKind::Assistant),
            expected,
            Some(scope),
            resolve_design_css,
        )
    }

    // The locked writer keeps the version and optional approval explicit.
    #[allow(clippy::too_many_arguments)]
    fn update_turn_guarded<F>(
        &self,
        id: &str,
        base_body: &str,
        body_html: &str,
        design_and_kind: (Option<&str>, HistoryKind),
        expected: &VersionToken,
        scope: Option<&crate::parallel_passages::CapturedParallelScope>,
        resolve_design_css: F,
    ) -> Result<DocumentMeta, StoreError>
    where
        F: FnOnce(&str) -> Result<String, StoreError>,
    {
        let (design, kind) = design_and_kind;
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        let current_token = VersionToken::derive(&current.meta, &current.body_html);

        if scope.is_some() && current_token != *expected {
            return Err(StoreError::VersionMismatch {
                current: Box::new(current_token),
            });
        }
        if scope.is_some_and(|scope| {
            scope.approval.document_id != id
                || scope.approval.identity != self.node_fp
                || scope.approval.expected_version != expected.encode()
        }) {
            return Err(StoreError::InvalidState(
                "parallel approval belongs to another owner, document or revision".into(),
            ));
        }
        let scoped_body = scope
            .map(|scope| {
                scope
                    .validate_candidate(&current.body_html, body_html, design)
                    .map_err(StoreError::InvalidState)
            })
            .transpose()?;
        let body_html = scoped_body.as_deref().unwrap_or(body_html);

        // The merge base is part of the captured turn, not a caller-selected
        // way to weaken the guard. Removing only the protected state element
        // makes an otherwise byte-exact comparison of the content the model
        // was allowed to edit.
        let base_matches_token = expected.body == VersionToken::digest(base_body);
        let content_unchanged =
            crate::tools::strip_state(base_body) == crate::tools::strip_state(&current.body_html);
        let design_unchanged = design.is_none() || expected.design == current_token.design;
        if !base_matches_token || !content_unchanged || !design_unchanged {
            return Err(StoreError::VersionMismatch {
                current: Box::new(current_token),
            });
        }

        let mut meta = current.meta.clone();
        if let Some(design) = design {
            meta.design = design.to_string();
        }
        let design_css = resolve_design_css(&meta.design)?;
        meta.modified = now_rfc3339();

        // DET-PAP-162 protects state from the model. The stored copy is
        // therefore authoritative whether model output omitted it, retained a
        // stale copy, or attempted to introduce one into a stateless document.
        let body = if scope.is_some() {
            body_html.to_string()
        } else {
            match crate::tools::state_json(&current.body_html) {
                Some(saved) => crate::tools::set_state_json(body_html, &saved),
                None => crate::tools::strip_state(body_html),
            }
        };
        if !current.meta.inherited_locks.is_empty() {
            meta.inherited_locks = Self::verify_clone_locks(&current, &body)?;
        }
        self.commit_history_change_locked(&current, meta, &body, &design_css, kind)
    }

    /// DET-PAP-067: the shared refusal check. Returns before any filesystem
    /// work, so a refused write leaves `document.html` and `meta.json`
    /// byte-identical and creates no temporary file.
    pub(crate) fn refuse_if_changed(
        &self,
        current: &Document,
        fields: WriteFields,
        expected: &VersionToken,
    ) -> Result<(), StoreError> {
        let now = VersionToken::derive(&current.meta, &current.body_html);
        if fields.unchanged(expected, &now) {
            Ok(())
        } else {
            Err(StoreError::VersionMismatch {
                current: Box::new(now),
            })
        }
    }

    /// DET-PAP-006 step 4: replace only the design style block and the
    /// `design` metadata field; body bytes untouched.
    pub fn apply_design(
        &self,
        id: &str,
        design: &str,
        design_css: &str,
        expected: Option<&VersionToken>,
    ) -> Result<DocumentMeta, StoreError> {
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        if let Some(expected) = expected {
            self.refuse_if_changed(&current, WriteFields::Design, expected)?;
        }
        let mut meta = current.meta.clone();
        meta.design = design.to_string();
        meta.modified = now_rfc3339();
        self.commit_history_change_locked(
            &current,
            meta,
            &current.body_html,
            design_css,
            HistoryKind::Design,
        )
    }

    /// Archive or unarchive (REQ-PAP-034): rewrites only meta.json;
    /// the standalone HTML bytes stay untouched.
    pub fn set_archived(
        &self,
        id: &str,
        archived: bool,
        expected: Option<&VersionToken>,
    ) -> Result<DocumentMeta, StoreError> {
        self.set_archived_checked(id, archived, expected, false)
    }

    pub(crate) fn set_archived_complete(
        &self,
        id: &str,
        archived: bool,
        expected: Option<&VersionToken>,
    ) -> Result<DocumentMeta, StoreError> {
        self.set_archived_checked(id, archived, expected, true)
    }
    fn set_archived_checked(
        &self,
        id: &str,
        archived: bool,
        expected: Option<&VersionToken>,
        complete: bool,
    ) -> Result<DocumentMeta, StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(expected) = expected {
            // Only the archived digest is compared, but the mismatch must
            // report a *complete* current token, which needs the body too.
            let current = self.read(id)?;
            if complete {
                let token = VersionToken::derive(&current.meta, &current.body_html);
                if token != *expected {
                    return Err(StoreError::VersionMismatch {
                        current: Box::new(token),
                    });
                }
            }
            self.refuse_if_changed(&current, WriteFields::Archived, expected)?;
        }
        let mut meta = self.read_meta(id)?;
        meta.archived = archived;
        // `modified` stays untouched: archiving is not a content modification,
        // and the list (sorted by modified) must keep the document's position.
        let meta_json = serde_json::to_string_pretty(&meta)
            .map_err(|e| StoreError::Corrupt(format!("metadata serialization failed: {e}")))?;
        self.write_atomic(&self.meta_path(id), &meta_json)?;
        Ok(meta)
    }

    /// Remove a package that was created in this request and never acknowledged.
    /// The archive gate does not apply: the caller is undoing its own create.
    pub fn abandon_create(&self, id: &str) -> Result<(), StoreError> {
        Self::check_id(id)?;
        let dir = self.dir(id);
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn upsert_synced(
        &self,
        meta: &DocumentMeta,
        body_html: &str,
        design_css: &str,
    ) -> Result<DocumentMeta, StoreError> {
        Self::check_id(&meta.id)?;
        let guard = self.lock_doc(&meta.id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.write_document(meta, body_html, design_css)?;
        Ok(meta.clone())
    }

    pub fn delete_synced(&self, id: &str) -> Result<(), StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.dir(id).exists() {
            return Ok(());
        }
        let reserved = self.deleting_path(id);
        if reserved.exists() {
            let _ = fs::remove_dir_all(&reserved);
        }
        fs::rename(self.dir(id), &reserved)?;
        self.finish_delete(id)?;
        Ok(())
    }

    /// Permanent removal of the whole package directory — only from the archived
    /// state (REQ-PAP-034): deletion is a deliberate two-step act.
    pub fn delete(&self, id: &str) -> Result<(), StoreError> {
        self.delete_expected(id, None)
    }

    pub(crate) fn delete_expected(
        &self,
        id: &str,
        expected: Option<&VersionToken>,
    ) -> Result<(), StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(expected) = expected {
            let current = self.version_token(id)?;
            if current != *expected {
                return Err(StoreError::VersionMismatch {
                    current: Box::new(current),
                });
            }
        }
        // read_meta also enforces consistent NotFound/Corrupt semantics here
        let meta = self.read_meta(id)?;
        if meta.waiting_drop.is_some() {
            return Err(StoreError::WaitingForDrop(id.to_string()));
        }
        if !meta.archived {
            return Err(StoreError::NotArchived(id.to_string()));
        }
        // REQ-PAP-034 / UT-PAP-009: leave every member intact when the
        // canonical directory cannot be removed. Recursive removal alone
        // can delete all files before failing on the final parent entry.
        let reserved = self.deleting_path(id);
        if reserved.exists() {
            return Err(StoreError::InvalidState(
                "Document deletion cleanup is unfinished".into(),
            ));
        }
        fs::rename(self.dir(id), &reserved)?;
        self.finish_delete(id)?;
        Ok(())
    }

    fn deleting_path(&self, id: &str) -> PathBuf {
        self.root.join(format!(".deleting-{id}"))
    }

    /// Finish physical deletion after the canonical package has already left
    /// the library. The authenticated lifecycle calls this on absent retries.
    pub(crate) fn finish_delete(&self, id: &str) -> Result<(), StoreError> {
        Self::check_id(id)?;
        let reserved = self.deleting_path(id);
        match fs::remove_dir_all(&reserved) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        crate::document_state::entered::remove_file(&self.entry_times_dir(), id)?;
        Ok(())
    }

    /// DET-PAP-017: read the document's dialog history. Absent file → empty
    /// (a document may have no dialog yet); unparseable → Corrupt.
    pub fn read_chat(&self, id: &str) -> Result<Vec<ChatTurn>, StoreError> {
        Self::check_id(id)?;
        let path = self.chat_path(id);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)?;
        serde_json::from_str(&raw)
            .map_err(|e| StoreError::Corrupt(format!("unreadable chat history for '{id}': {e}")))
    }

    /// DET-PAP-017: append turns to the document's dialog history.
    pub fn append_chat(&self, id: &str, turns: &[ChatTurn]) -> Result<(), StoreError> {
        self.edit_chat(id, None, turns).map(|_| ())
    }

    /// DET-PAP-404: drop the failed attempt a retry replaces and append the
    /// retry's turns in one atomic write.
    pub fn append_chat_replacing(
        &self,
        id: &str,
        replaces: &str,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError> {
        self.edit_chat(id, Some(replaces), turns)
    }

    fn edit_chat(
        &self,
        id: &str,
        replaces: Option<&str>,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError> {
        let _guard = self
            .chat_append_lock
            .lock()
            .map_err(|_| StoreError::Corrupt("chat append lock poisoned".into()))?;
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let mut history = self.read_chat(id)?;
        let dropped = replaces
            .is_some_and(|failure| super::model::drop_failed_attempt(&mut history, failure));
        history.extend_from_slice(turns);
        let json = serde_json::to_string_pretty(&history)
            .map_err(|e| StoreError::Corrupt(format!("chat serialization failed: {e}")))?;
        self.write_atomic(&self.chat_path(id), &json)?;
        Ok(dropped)
    }
}

/// Extract the author's own non-state `<script>` blocks from trusted document HTML.
fn extract_author_scripts(body_html: &str) -> Vec<String> {
    let mut scripts = Vec::new();
    let lower = body_html.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("<script") {
        let start = cursor + rel_start;
        let after_tag = start + "<script".len();
        let next_ch = lower.as_bytes().get(after_tag).copied();
        if !matches!(next_ch, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
            cursor = after_tag;
            continue;
        }
        let Some(rel_end) = lower[start..].find("</script>") else {
            break;
        };
        let end = start + rel_end + "</script>".len();
        let tag_end = lower[start..end]
            .find('>')
            .map(|i| start + i)
            .unwrap_or(end);
        let open_tag = &lower[start..tag_end];
        let reserved = open_tag.contains("data-papyrus-state")
            || open_tag.contains("data-papyrus-proof")
            || open_tag.contains("data-papyrus-ledger")
            || open_tag.contains("data-papyrus-provenance");
        if !reserved {
            scripts.push(body_html[start..end].to_string());
        }
        cursor = end;
    }
    scripts
}
