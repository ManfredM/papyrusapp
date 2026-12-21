//! REQ-PAP-278 / DET-PAP-273: installation-scoped, identity-explicit read access.
use crate::{
    document_events::{sha256_hex as doc_sha256_hex, DocumentEventKind},
    document_state::StateOperation,
    document_store::repository::{EnteredOutcome, EnteredOutcomeStatus, EnteredStateOp},
    identities::IdentityRegistry,
    p2p::PeerStore,
    store::{DocumentStore, StoreError},
};
use papyrus_companion::{
    ConversationAttachImageRequest, ConversationDeliveryPlan, ConversationEntry,
    ConversationManageSourceRequest, ConversationMention, ConversationPlanStep,
    ConversationReviewComment, ConversationSendRequest, ConversationSource,
    ConversationSourceAction, ConversationStopRequest, ConversationUsageBucket,
    ConversationUsageSummary, Document, DocumentEventFrame, DocumentRef, Error, Identity, Library,
    Request, Response, Result, SearchExclusions, SearchHealth, SearchIdentityStatus, SearchPhase,
    SearchQueryOutcome, SearchResult, SearchScope, SearchStatus, Server, SetDocumentModelRequest,
    SnippetFragment, Source, StateOp, SubscribeDocumentRequest, TreeFolder, WriteOutcome,
    WriteRequest, CAPABILITY_CONVERSATION_ATTACHMENTS, CAPABILITY_CONVERSATION_SOURCES,
    CAPABILITY_DOCUMENT_CONVERSATION, CAPABILITY_DOCUMENT_EVENTS, CAPABILITY_DOCUMENT_STATE,
    CAPABILITY_DOCUMENT_STREAM, CAPABILITY_LIBRARY_TREE, CAPABILITY_MODEL_SELECTION,
    CAPABILITY_SEARCH, CONVERSATION_PAGE_SIZE, MAX_CONVERSATION_ATTACHMENT_BYTES, PAGE_SIZE,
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
                // Issue #1739: paired phones save document entries.
                // Issue #1740: paired phones read and continue document conversations.
                capabilities: vec![
                    CAPABILITY_LIBRARY_TREE.into(),
                    CAPABILITY_SEARCH.into(),
                    CAPABILITY_DOCUMENT_STREAM.into(),
                    CAPABILITY_DOCUMENT_STATE.into(),
                    CAPABILITY_DOCUMENT_CONVERSATION.into(),
                    CAPABILITY_DOCUMENT_EVENTS.into(),
                    CAPABILITY_CONVERSATION_ATTACHMENTS.into(),
                    CAPABILITY_MODEL_SELECTION.into(),
                    CAPABILITY_CONVERSATION_SOURCES.into(),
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
            Request::Documents { identity, .. }
            | Request::Read { identity, .. }
            | Request::ReaderState { identity, .. }
            | Request::ConversationRead { identity, .. }
            | Request::ConversationStatus { identity, .. }
            | Request::ModelsList { identity, .. } => identity.clone(),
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
            Request::ReaderState {
                source,
                document_id,
                ..
            } => {
                let reader_entries = if current.fingerprint == identity {
                    current.reader_entries.clone()
                } else {
                    Arc::new(crate::reader_entries::ReaderEntries::new(&root))
                };
                read_reader_state(
                    &identity,
                    &store,
                    &peers,
                    &reader_entries,
                    source,
                    &document_id,
                )
            }
            Request::ConversationRead {
                source,
                document_id,
                offset,
                limit,
                ..
            } => {
                read_conversation(
                    &registry,
                    &identity,
                    &root,
                    &store,
                    &peers,
                    source,
                    &document_id,
                    offset,
                    limit,
                )
                .await
            }
            Request::ConversationStatus {
                source,
                document_id,
                ..
            } => {
                read_conversation_status(&registry, &identity, &store, &peers, source, &document_id)
                    .await
            }
            Request::ModelsList {
                source,
                document_id,
                ..
            } => {
                let Some(host) = registry.companion_authoring() else {
                    return Err(Error("Authoring host is unavailable on the computer"));
                };
                host.models_list(&identity, source, &document_id).await
            }
            _ => Err(Error("Unsupported companion operation")),
        }
    }

    async fn write(&self, request: WriteRequest) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if matches!(request.source, Source::Local | Source::Publication)
            && DocumentStore::check_id(&request.document_id).is_err()
        {
            return Ok(Response::Refused);
        }
        let target = match registry.companion_write_target(&request.identity) {
            Ok(target) => target,
            Err(_) => return Ok(Response::Refused),
        };
        let doc_ref = DocumentRef {
            identity: request.identity.clone(),
            source: request.source.clone(),
            document_id: request.document_id.clone(),
        };
        let all_refused = |reason: &str| Response::StateWritten {
            document: doc_ref.clone(),
            outcomes: request
                .operations
                .iter()
                .map(|op| WriteOutcome::refused(&op.id, reason))
                .collect(),
        };
        let Some((root, store, reader_entries)) = target else {
            return Ok(all_refused("not-writable"));
        };
        if request.source == Source::Publication {
            return Ok(all_refused("not-writable"));
        }
        let peers = PeerStore {
            root,
            lock: Arc::new(Mutex::new(())),
        };
        let ops: Vec<EnteredStateOp> = request
            .operations
            .iter()
            .map(|op| EnteredStateOp {
                id: op.id.clone(),
                state_op: match op.op {
                    StateOp::Set => StateOperation::Set {
                        path: op.path.clone(),
                        value: op.value.clone().unwrap_or(serde_json::Value::Null),
                    },
                    StateOp::Delete => StateOperation::Delete {
                        path: op.path.clone(),
                    },
                },
                entered_ms: op.entered_ms,
            })
            .collect();
        let received_ms = crate::document_state::entered::now_ms();
        let sent_ms = request.sent_ms;
        let source = request.source.clone();
        let identity_for_blocking = request.identity.clone();
        let document_id = request.document_id.clone();
        let registry_for_blocking = Arc::clone(&registry);
        let (entered_outcomes, stored, updated_body) = tokio::task::spawn_blocking(move || {
            write_entered_blocking(
                &registry_for_blocking,
                &identity_for_blocking,
                &store,
                &peers,
                &reader_entries,
                source,
                &document_id,
                received_ms,
                sent_ms,
                &ops,
            )
        })
        .await
        .map_err(|_| Error("Cannot save document entries"))??;

        if stored {
            let source_wire = match request.source {
                Source::Local => "local",
                Source::Inbox => "inbox",
                Source::Publication => "publication",
            };
            if let Ok(targets) = registry.search_targets() {
                if let Some((_, service)) = targets
                    .into_iter()
                    .find(|(profile, _)| profile.fingerprint == request.identity)
                {
                    service.schedule_upsert(request.document_id.clone());
                }
            }
            let event_sha = updated_body
                .as_deref()
                .map(|b| doc_sha256_hex(b.as_bytes()));
            if let Some(body) = updated_body {
                let current = registry.current();
                if current.fingerprint == request.identity {
                    registry.notify_document_changed(current, &request.document_id, &body);
                }
            }
            registry.publish_document_event(
                &request.identity,
                source_wire,
                &request.document_id,
                DocumentEventKind::StateChanged,
                event_sha,
                None,
            );
        }
        let outcomes = entered_outcomes
            .into_iter()
            .map(|outcome| match outcome.status {
                EnteredOutcomeStatus::Saved => WriteOutcome::saved(outcome.id),
                EnteredOutcomeStatus::Superseded => WriteOutcome::superseded(outcome.id),
                EnteredOutcomeStatus::Refused(reason) => WriteOutcome::refused(outcome.id, reason),
            })
            .collect();
        Ok(Response::StateWritten {
            document: doc_ref,
            outcomes,
        })
    }

    async fn send_conversation(&self, request: ConversationSendRequest) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if matches!(request.source, Source::Local | Source::Publication)
            && DocumentStore::check_id(&request.document_id).is_err()
        {
            return Ok(Response::Refused);
        }
        let Some(host) = registry.companion_authoring() else {
            return Err(Error("Conversation host is unavailable"));
        };
        host.send(request).await
    }

    async fn stop_conversation(&self, request: ConversationStopRequest) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if matches!(request.source, Source::Local | Source::Publication)
            && DocumentStore::check_id(&request.document_id).is_err()
        {
            return Ok(Response::Refused);
        }
        let Some(host) = registry.companion_authoring() else {
            return Err(Error("Conversation host is unavailable"));
        };
        host.stop(request).await
    }

    async fn attach_image(&self, request: ConversationAttachImageRequest) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if request.source != Source::Local || DocumentStore::check_id(&request.document_id).is_err()
        {
            return Ok(Response::Refused);
        }
        if request.bytes.is_empty()
            || (request.bytes.len() as u64) > MAX_CONVERSATION_ATTACHMENT_BYTES
        {
            return Err(Error("Attached image exceeds the supported size"));
        }
        if !attachment_magic_matches_mime(&request.bytes, &request.mime_type) {
            return Err(Error(
                "Attached file is not a valid image of the declared type",
            ));
        }
        let is_live_identity = registry.list().into_iter().any(|p| {
            p.fingerprint == request.identity
                && p.state == crate::identities::ProfileState::Established
        });
        if !is_live_identity {
            return Ok(Response::Refused);
        }
        let (root, _guard) = registry
            .companion_profile(&request.identity)
            .await
            .map_err(|_| Error("Identity is unavailable"))?;
        let current = registry.current();
        let store = if current.fingerprint == request.identity {
            current.store.clone()
        } else {
            Arc::new(DocumentStore::for_companion_read(
                root.join("documents"),
                request.identity.clone(),
            ))
        };
        let doc = store
            .read(&request.document_id)
            .map_err(|_| unavailable())?;
        if doc.meta.immutable {
            return Ok(Response::Refused);
        }
        let sources_store = if current.fingerprint == request.identity {
            current.sources.clone()
        } else {
            Arc::new(crate::local_sources::LocalSourceStore::new(
                root.join("documents"),
            ))
        };
        let (_, stored) = sources_store
            .ingest_managed_bytes_with_key(
                &request.document_id,
                &request.name,
                Some(&request.mime_type),
                "image",
                Some(&request.ingestion_key),
                &request.bytes,
            )
            .map_err(|_| Error("Cannot store attached image"))?;
        registry.publish_document_event(
            &request.identity,
            "local",
            &request.document_id,
            DocumentEventKind::ConversationUpdated,
            None,
            None,
        );
        Ok(Response::ConversationImageAttached {
            document: DocumentRef {
                identity: request.identity,
                source: request.source,
                document_id: request.document_id,
            },
            source_id: stored.id,
            name: stored.name,
            mime_type: stored.mime_type.unwrap_or(request.mime_type),
            size: stored.size.unwrap_or(request.bytes.len() as u64),
        })
    }

    async fn set_document_model(&self, request: SetDocumentModelRequest) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if request.source != Source::Local || DocumentStore::check_id(&request.document_id).is_err()
        {
            return Ok(Response::Refused);
        }
        let Some(host) = registry.companion_authoring() else {
            return Err(Error("Authoring host is unavailable on the computer"));
        };
        host.set_document_model(request).await
    }

    async fn manage_source(&self, request: ConversationManageSourceRequest) -> Result<Response> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if request.source != Source::Local || DocumentStore::check_id(&request.document_id).is_err()
        {
            return Ok(Response::Refused);
        }
        let (root, store, _entries) = match registry.companion_write_target(&request.identity) {
            Ok(Some(t)) => t,
            Ok(None) | Err(_) => return Ok(Response::Refused),
        };
        let Ok(doc) = store.read(&request.document_id) else {
            return Ok(Response::Refused);
        };
        if doc.meta.immutable {
            return Ok(Response::Refused);
        }
        let current = registry.current();
        let sources_store = if current.fingerprint == request.identity {
            current.sources.clone()
        } else {
            Arc::new(crate::local_sources::LocalSourceStore::new(
                root.join("documents"),
            ))
        };
        let result = match request.action {
            ConversationSourceAction::MoveToContext => {
                sources_store.set_context(&request.document_id, &request.source_id, true)
            }
            ConversationSourceAction::MoveToParking => {
                sources_store.set_context(&request.document_id, &request.source_id, false)
            }
            ConversationSourceAction::Remove => {
                sources_store.remove(&request.document_id, &request.source_id)
            }
        };
        if let Err(err) = result {
            return match err {
                crate::local_sources::SourceError::SourceNotFound => Ok(Response::Error {
                    message: "That source is no longer attached to this document.".into(),
                }),
                _ => Err(Error("Could not update source on this computer")),
            };
        }
        registry.publish_document_event(
            &request.identity,
            "local",
            &request.document_id,
            crate::document_events::DocumentEventKind::ConversationUpdated,
            None,
            None,
        );
        let ref_designs = sources_store.reference_designs(&request.document_id);
        let sources =
            project_conversation_sources(&sources_store, &request.document_id, &ref_designs);
        Ok(Response::ConversationSourcesUpdated {
            document: DocumentRef {
                identity: request.identity,
                source: request.source,
                document_id: request.document_id,
            },
            sources,
        })
    }

    async fn subscribe_document(
        &self,
        request: SubscribeDocumentRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<DocumentEventFrame>> {
        let registry = self.0.upgrade().ok_or(Error("Desktop is shutting down"))?;
        let _gate = registry.companion_gate().await;
        if matches!(request.source, Source::Local | Source::Publication)
            && DocumentStore::check_id(&request.document_id).is_err()
        {
            return Err(unavailable());
        }
        let mut rx = registry.document_events.subscribe();
        let snapshot_hash = read_document_watch_hash(
            &registry,
            &request.identity,
            &request.source,
            &request.document_id,
        )
        .await?;
        let (tx, out_rx) = tokio::sync::mpsc::channel(32);
        let source_wire = match request.source {
            Source::Local => "local",
            Source::Inbox => "inbox",
            Source::Publication => "publication",
        };
        let weak = self.0.clone();
        tokio::spawn(async move {
            if let Some(known) = request.known_sha256.as_deref() {
                if let Some((ref current_sha, ref modified)) = snapshot_hash {
                    if known != current_sha {
                        let _ = tx
                            .send(DocumentEventFrame {
                                event: "document_changed".into(),
                                identity: request.identity.clone(),
                                source: request.source.clone(),
                                document_id: request.document_id.clone(),
                                sha256: Some(current_sha.clone()),
                                modified: modified.clone(),
                            })
                            .await;
                    }
                }
            }

            let mut pending_doc: Option<DocumentEventKind> = None;
            let mut pending_conv = false;
            let debounce = tokio::time::sleep(std::time::Duration::from_secs(3600));
            tokio::pin!(debounce);
            let mut debounce_active = false;

            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    received = rx.recv() => {
                        match received {
                            Ok(event)
                                if event.identity == request.identity
                                    && event.document_id == request.document_id
                                    && matches!(
                                        event.kind,
                                        DocumentEventKind::DocumentChanged
                                            | DocumentEventKind::StateChanged
                                            | DocumentEventKind::ConversationUpdated
                                            | DocumentEventKind::Deleted
                                    )
                                    && (event.source == source_wire || event.source == "local") =>
                            {
                                if event.kind == DocumentEventKind::Deleted {
                                    let _ = tx.send(DocumentEventFrame {
                                        event: "deleted".into(),
                                        identity: request.identity.clone(),
                                        source: request.source.clone(),
                                        document_id: request.document_id.clone(),
                                        sha256: None,
                                        modified: None,
                                    }).await;
                                    break;
                                }
                                if event.kind == DocumentEventKind::ConversationUpdated {
                                    pending_conv = true;
                                } else {
                                    pending_doc = Some(match (pending_doc, event.kind) {
                                        (Some(DocumentEventKind::DocumentChanged), _) => DocumentEventKind::DocumentChanged,
                                        (_, kind) => kind,
                                    });
                                }
                                debounce.as_mut().reset(tokio::time::Instant::now() + std::time::Duration::from_millis(120));
                                debounce_active = true;
                            }
                            Ok(_) => {}
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                pending_doc = Some(DocumentEventKind::DocumentChanged);
                                pending_conv = true;
                                debounce.as_mut().reset(tokio::time::Instant::now() + std::time::Duration::from_millis(20));
                                debounce_active = true;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                    () = &mut debounce, if debounce_active => {
                        debounce_active = false;
                        if let Some(kind) = pending_doc.take() {
                            let Some(registry) = weak.upgrade() else { break; };
                            let (sha256, modified) = match read_document_watch_hash(
                                &registry,
                                &request.identity,
                                &request.source,
                                &request.document_id,
                            )
                            .await
                            {
                                Ok(Some((s, m))) => (Some(s), m),
                                Ok(None) => (None, None),
                                Err(_) => {
                                    let _ = tx.send(DocumentEventFrame {
                                        event: "deleted".into(),
                                        identity: request.identity.clone(),
                                        source: request.source.clone(),
                                        document_id: request.document_id.clone(),
                                        sha256: None,
                                        modified: None,
                                    }).await;
                                    break;
                                }
                            };
                            if tx.send(DocumentEventFrame {
                                event: kind.as_wire().into(),
                                identity: request.identity.clone(),
                                source: request.source.clone(),
                                document_id: request.document_id.clone(),
                                sha256,
                                modified,
                            }).await.is_err() {
                                break;
                            }
                        }
                        if std::mem::take(&mut pending_conv)
                            && tx.send(DocumentEventFrame {
                                event: "conversation_updated".into(),
                                identity: request.identity.clone(),
                                source: request.source.clone(),
                                document_id: request.document_id.clone(),
                                sha256: None,
                                modified: None,
                            }).await.is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        Ok(out_rx)
    }
}

async fn read_document_watch_hash(
    registry: &IdentityRegistry,
    identity: &str,
    source: &Source,
    document_id: &str,
) -> Result<Option<(String, Option<String>)>> {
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
    let peers = PeerStore {
        root,
        lock: Arc::new(Mutex::new(())),
    };
    match source {
        Source::Local => {
            let meta = store.read_meta(document_id).map_err(|_| unavailable())?;
            let html = store
                .standalone_html(document_id)
                .map_err(|_| Error("Cannot read document"))?;
            Ok(Some((doc_sha256_hex(html.as_bytes()), Some(meta.modified))))
        }
        Source::Inbox => {
            let item = peers
                .list_inbox()
                .map_err(|_| Error("Cannot list Inbox"))?
                .into_iter()
                .find(|item| item.name == document_id)
                .ok_or_else(unavailable)?;
            let bytes = peers
                .read_inbox(document_id)
                .map_err(|_| Error("Cannot read Inbox document"))?;
            Ok(Some((doc_sha256_hex(&bytes), Some(item.received_at))))
        }
        Source::Publication => {
            store.read_meta(document_id).map_err(|_| unavailable())?;
            Ok(None)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn read_conversation(
    registry: &Arc<IdentityRegistry>,
    identity: &str,
    root: &Path,
    store: &DocumentStore,
    peers: &PeerStore,
    source: Source,
    document_id: &str,
    offset: usize,
    limit: Option<usize>,
) -> Result<Response> {
    if matches!(source, Source::Local | Source::Publication)
        && DocumentStore::check_id(document_id).is_err()
    {
        return Err(unavailable());
    }
    let retired = registry
        .list_retired()
        .into_iter()
        .any(|p| p.fingerprint == identity)
        || !registry.list().into_iter().any(|p| {
            p.fingerprint == identity && p.state == crate::identities::ProfileState::Established
        });
    let doc_ref = DocumentRef {
        identity: identity.into(),
        source: source.clone(),
        document_id: document_id.into(),
    };
    let page_limit = limit
        .unwrap_or(CONVERSATION_PAGE_SIZE)
        .clamp(1, CONVERSATION_PAGE_SIZE);
    let current = registry.current();
    let live = registry.live_conversations.snapshot(identity, document_id);

    match source {
        Source::Inbox => {
            let item = peers
                .list_inbox()
                .map_err(|_| Error("Cannot list Inbox"))?
                .into_iter()
                .find(|item| item.name == document_id)
                .ok_or_else(unavailable)?;
            let notice = ConversationEntry {
                id: format!("received-{document_id}"),
                kind: "received_notice".into(),
                timestamp: item.received_at.clone(),
                title: Some("Received document".into()),
                text: Some("You received this signed document in your Inbox. Import an editable copy on your computer to start a conversation.".into()),
                badge: Some("Read-only".into()),
                ..Default::default()
            };
            let entries = if offset == 0 { vec![notice] } else { vec![] };
            return Ok(Response::Conversation {
                document: doc_ref,
                entries,
                total_entries: 1,
                next_offset: None,
                sources: vec![],
                reviews: vec![],
                live: None,
                writable: false,
                read_only_reason: Some(
                    "Documents in your Inbox cannot be changed by a conversation.".into(),
                ),
                model_ready: false,
                model_label: None,
                active_thinking: None,
                model_unavailable_reason: None,
                document_modified: item.received_at,
                document_etag: None,
            });
        }
        Source::Publication => {
            let meta = store.read_meta(document_id).map_err(|_| unavailable())?;
            let notice = ConversationEntry {
                id: format!("publication-{document_id}"),
                kind: "received_notice".into(),
                timestamp: meta.modified.clone(),
                title: Some("Signed version".into()),
                text: Some("Signed versions cannot be changed. Open the working document to continue its conversation.".into()),
                badge: Some("Read-only".into()),
                ..Default::default()
            };
            let entries = if offset == 0 { vec![notice] } else { vec![] };
            return Ok(Response::Conversation {
                document: doc_ref,
                entries,
                total_entries: 1,
                next_offset: None,
                sources: vec![],
                reviews: vec![],
                live: None,
                writable: false,
                read_only_reason: Some(
                    "Signed versions cannot be changed by a conversation.".into(),
                ),
                model_ready: false,
                model_label: None,
                active_thinking: None,
                model_unavailable_reason: None,
                document_modified: meta.modified,
                document_etag: None,
            });
        }
        Source::Local => {}
    }

    let doc = store.read(document_id).map_err(|_| unavailable())?;
    let document_etag = store.version_token(document_id).ok().map(|t| t.encode());
    let sources_store = if current.fingerprint == identity {
        current.sources.clone()
    } else {
        Arc::new(crate::local_sources::LocalSourceStore::new(
            root.join("documents"),
        ))
    };
    let ref_designs = sources_store.reference_designs(document_id);
    let sources = project_conversation_sources(&sources_store, document_id, &ref_designs);

    let mut reviews = Vec::new();
    let review_source = crate::reviews::source_from_meta(&doc.meta).ok();
    if let (Some(rev_src), true) = (
        review_source,
        current.fingerprint == identity || root.join("reviews").is_dir(),
    ) {
        let rev_store = if current.fingerprint == identity {
            Some(current.reviews.clone())
        } else {
            crate::reviews::ReviewStore::new(root).ok().map(Arc::new)
        };
        if let Some(rev_store) = rev_store {
            if let Ok(local) = rev_store.list_local(&rev_src) {
                for c in local {
                    let decision = Some(format!("{:?}", c.state).to_lowercase());
                    reviews.push(ConversationReviewComment {
                        id: c.id,
                        author: None,
                        target_text: (!c.target.context.is_empty()).then_some(c.target.context),
                        text: c.text,
                        timestamp: c.created_at,
                        resolved: false,
                        decision,
                    });
                }
            }
            if let Ok(received) = rev_store.list_received() {
                for rx in received {
                    if rx.envelope.payload.source == rev_src {
                        let author = rx.envelope.payload.commenter.clone();
                        for c in rx.envelope.payload.comments {
                            reviews.push(ConversationReviewComment {
                                id: c.comment_id,
                                author: Some(author.clone()),
                                target_text: (!c.target.context.is_empty())
                                    .then_some(c.target.context),
                                text: c.text,
                                timestamp: rx.received_at.clone(),
                                resolved: false,
                                decision: None,
                            });
                        }
                    }
                }
            }
        }
    }

    let mut timeline: Vec<ConversationEntry> = Vec::new();
    if doc.meta.immutable {
        timeline.push(ConversationEntry {
            id: format!("received-{document_id}"),
            kind: "received_notice".into(),
            timestamp: doc.meta.modified.clone(),
            title: Some("Received document".into()),
            text: Some("This document was signed and fixed by its author. Make an editable copy on your computer to continue a conversation.".into()),
            badge: Some("Read-only".into()),
            ..Default::default()
        });
        for rev in &reviews {
            timeline.push(ConversationEntry {
                id: format!("review-{}", rev.id),
                kind: "review_comment".into(),
                timestamp: rev.timestamp.clone(),
                title: rev.author.clone().or_else(|| Some("Review note".into())),
                text: Some(rev.text.clone()),
                detail: rev.target_text.clone(),
                status: rev.decision.clone(),
                badge: Some(if rev.resolved { "Resolved" } else { "Comment" }.into()),
                ..Default::default()
            });
        }
    } else {
        for src in &sources {
            timeline.push(ConversationEntry {
                id: format!("source-{}", src.id),
                kind: "attached_source".into(),
                timestamp: String::new(),
                title: Some(src.label.clone()),
                text: src.reference_design.clone().or_else(|| src.path.clone()),
                detail: src.reference_status.clone(),
                status: Some(
                    if src.in_context {
                        "in_context"
                    } else {
                        "parked"
                    }
                    .into(),
                ),
                badge: Some(src.kind.clone()),
                mentions: src
                    .reference_document_id
                    .as_ref()
                    .map(|id| {
                        vec![ConversationMention {
                            id: id.clone(),
                            title: src
                                .reference_title
                                .clone()
                                .unwrap_or_else(|| src.label.clone()),
                        }]
                    })
                    .unwrap_or_default(),
                path: src.path.clone(),
                thumbnail_data_url: src.thumbnail_data_url.clone(),
                ..Default::default()
            });
        }
        for rev in &reviews {
            timeline.push(ConversationEntry {
                id: format!("review-{}", rev.id),
                kind: "review_comment".into(),
                timestamp: rev.timestamp.clone(),
                title: rev.author.clone().or_else(|| Some("Review note".into())),
                text: Some(rev.text.clone()),
                detail: rev.target_text.clone(),
                status: rev.decision.clone(),
                badge: Some(if rev.resolved { "Resolved" } else { "Comment" }.into()),
                ..Default::default()
            });
        }

        let turns = store.read_chat(document_id).unwrap_or_default();
        for (idx, turn) in turns.iter().enumerate() {
            let ts = turn.timestamp.clone();
            if turn.role == "user" {
                let mentions = extract_document_mentions(&turn.text, &sources);
                timeline.push(ConversationEntry {
                    id: format!("turn-{idx}-user"),
                    kind: "user_message".into(),
                    timestamp: ts,
                    text: Some(turn.text.clone()),
                    mentions,
                    ..Default::default()
                });
            } else {
                if let Some(route) = &turn.route {
                    timeline.push(ConversationEntry {
                        id: format!("turn-{idx}-route"),
                        kind: "model_route".into(),
                        timestamp: ts.clone(),
                        title: Some("Model route".into()),
                        route_provider: Some(route.provider.to_string()),
                        route_model: Some(route.selected_model.clone()),
                        route_mode: Some(route.mode.clone()),
                        thinking: (!route.reasoning_effort.is_empty())
                            .then(|| route.reasoning_effort.clone()),
                        ..Default::default()
                    });
                }
                if let Some(plan) = &turn.plan {
                    timeline.push(ConversationEntry {
                        id: format!("turn-{idx}-plan"),
                        kind: "delivery_plan".into(),
                        timestamp: ts.clone(),
                        title: Some("Plan".into()),
                        plan: Some(ConversationDeliveryPlan {
                            request: plan.request.clone(),
                            revision: plan.revision,
                            steps: plan
                                .steps
                                .iter()
                                .map(|s| ConversationPlanStep {
                                    title: s.title.clone(),
                                    state: serde_json::to_value(s.state)
                                        .ok()
                                        .and_then(|v| v.as_str().map(str::to_owned))
                                        .unwrap_or_else(|| "pending".into()),
                                    detail: s.error.clone().or_else(|| s.result.clone()),
                                    changed: s.changed,
                                })
                                .collect(),
                        }),
                        ..Default::default()
                    });
                }
                let is_failure = turn.retryable == Some(true)
                    || turn.text.starts_with("⚠ ")
                    || matches!(
                        turn.notice.as_deref(),
                        Some("stopped" | "image_unresolved" | "review_anchor_conflict")
                    );
                timeline.push(ConversationEntry {
                    id: format!("turn-{idx}-assistant"),
                    kind: if is_failure {
                        "refusal_or_error"
                    } else {
                        "assistant_message"
                    }
                    .into(),
                    timestamp: ts.clone(),
                    title: is_failure.then(|| {
                        if turn.notice.as_deref() == Some("stopped") {
                            "Stopped".into()
                        } else {
                            "Could not finish".into()
                        }
                    }),
                    text: Some(turn.text.clone()),
                    notice: turn.notice.clone(),
                    changed: turn.changed,
                    retryable: turn.retryable,
                    ..Default::default()
                });
                if let Some(usage) = turn.usage.as_ref().and_then(parse_usage_summary) {
                    timeline.push(ConversationEntry {
                        id: format!("turn-{idx}-usage"),
                        kind: "usage_summary".into(),
                        timestamp: ts,
                        title: Some("Usage".into()),
                        usage: Some(usage),
                        ..Default::default()
                    });
                }
            }
        }

        if let Ok(accesses) = sources_store.disclosures(document_id) {
            for access in accesses {
                timeline.push(ConversationEntry {
                    id: format!("access-{}", access.id),
                    kind: "source_access".into(),
                    timestamp: access.timestamp,
                    title: Some(access.operation),
                    text: access.actual.or(access.requested),
                    detail: access.detail,
                    status: Some(access.status),
                    path: (!access.path.is_empty()).then_some(access.path),
                    ..Default::default()
                });
            }
        }
        if let Ok(uploads) = sources_store.uploads().disclosures(document_id) {
            for upload in uploads {
                timeline.push(ConversationEntry {
                    id: format!("upload-{}", upload.id),
                    kind: "model_file_upload".into(),
                    timestamp: upload.timestamp,
                    title: Some(if upload.local {
                        "File shared locally".into()
                    } else {
                        "File sent to model".into()
                    }),
                    detail: upload.detail.or(Some(upload.model_label)),
                    status: Some(upload.status),
                    path: Some(upload.path),
                    scope: Some(upload.scope),
                    local: Some(upload.local),
                    ..Default::default()
                });
            }
        }
        if let Some(jobs) = crate::helpers::list_jobs(document_id, &doc.body_html)
            .get("jobs")
            .and_then(|v| v.as_array())
        {
            for job in jobs {
                let job_id = job["job_id"].as_str().unwrap_or_default().to_string();
                let anchors = job["anchors"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                timeline.push(ConversationEntry {
                    id: format!("helper-{job_id}"),
                    kind: "helper_job".into(),
                    timestamp: job["started_at"].as_str().unwrap_or_default().to_string(),
                    title: job["title"]
                        .as_str()
                        .or_else(|| job["helper"].as_str())
                        .map(str::to_string),
                    status: job["status"].as_str().map(str::to_string),
                    anchors,
                    ..Default::default()
                });
            }
        }
        if let Some(ref snap) = live {
            if !snap.active {
                for step in &snap.tool_steps {
                    timeline.push(ConversationEntry {
                        id: step.id.clone(),
                        kind: "tool_step".into(),
                        timestamp: step.timestamp.clone(),
                        title: Some(step.label.clone()),
                        detail: step.detail.clone(),
                        status: Some(step.status.clone()),
                        ..Default::default()
                    });
                }
            }
        }
        timeline.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    }

    let total_entries = timeline.len();
    let end = offset.saturating_add(page_limit).min(total_entries);
    let slice = if offset < total_entries {
        timeline[offset..end].to_vec()
    } else {
        Vec::new()
    };
    let next_offset = (end < total_entries).then_some(end);

    let (writable, read_only_reason) = if retired {
        (
            false,
            Some("Retired identities cannot continue conversations.".into()),
        )
    } else if doc.meta.immutable {
        (
            false,
            Some(
                "This document was signed by its author and cannot be changed by a conversation."
                    .into(),
            ),
        )
    } else {
        (true, None)
    };
    let (model_ready, model_label, active_thinking, model_unavailable_reason) = if writable {
        if let Some(host) = registry.companion_authoring() {
            let (ready, label, reason) = host.model_status(identity, document_id).await;
            let thinking = host.active_thinking(identity, document_id).await;
            (ready, label, thinking, reason)
        } else {
            (
                false,
                None,
                None,
                Some("Authoring host is unavailable on the computer.".into()),
            )
        }
    } else {
        (false, None, None, None)
    };

    Ok(Response::Conversation {
        document: doc_ref,
        entries: slice,
        total_entries,
        next_offset,
        sources,
        reviews,
        live,
        writable,
        read_only_reason,
        model_ready,
        model_label,
        active_thinking,
        model_unavailable_reason,
        document_modified: doc.meta.modified,
        document_etag,
    })
}

async fn read_conversation_status(
    registry: &Arc<IdentityRegistry>,
    identity: &str,
    store: &DocumentStore,
    peers: &PeerStore,
    source: Source,
    document_id: &str,
) -> Result<Response> {
    if matches!(source, Source::Local | Source::Publication)
        && DocumentStore::check_id(document_id).is_err()
    {
        return Err(unavailable());
    }
    let retired = registry
        .list_retired()
        .into_iter()
        .any(|p| p.fingerprint == identity)
        || !registry.list().into_iter().any(|p| {
            p.fingerprint == identity && p.state == crate::identities::ProfileState::Established
        });
    let doc_ref = DocumentRef {
        identity: identity.into(),
        source: source.clone(),
        document_id: document_id.into(),
    };
    match source {
        Source::Inbox => {
            let item = peers
                .list_inbox()
                .map_err(|_| Error("Cannot list Inbox"))?
                .into_iter()
                .find(|item| item.name == document_id)
                .ok_or_else(unavailable)?;
            return Ok(Response::ConversationStatus {
                document: doc_ref,
                live: None,
                total_entries: 1,
                document_modified: item.received_at,
                document_etag: None,
                writable: false,
                read_only_reason: Some(
                    "Documents in your Inbox cannot be changed by a conversation.".into(),
                ),
                model_ready: false,
                model_unavailable_reason: None,
            });
        }
        Source::Publication => {
            let meta = store.read_meta(document_id).map_err(|_| unavailable())?;
            return Ok(Response::ConversationStatus {
                document: doc_ref,
                live: None,
                total_entries: 1,
                document_modified: meta.modified,
                document_etag: None,
                writable: false,
                read_only_reason: Some(
                    "Signed versions cannot be changed by a conversation.".into(),
                ),
                model_ready: false,
                model_unavailable_reason: None,
            });
        }
        Source::Local => {}
    }
    let meta = store.read_meta(document_id).map_err(|_| unavailable())?;
    let document_etag = store.version_token(document_id).ok().map(|t| t.encode());
    let total_entries = store.read_chat(document_id).map(|t| t.len()).unwrap_or(0);
    let live = registry.live_conversations.snapshot(identity, document_id);
    let (writable, read_only_reason) = if retired {
        (
            false,
            Some("Retired identities cannot continue conversations.".into()),
        )
    } else if meta.immutable {
        (
            false,
            Some(
                "This document was signed by its author and cannot be changed by a conversation."
                    .into(),
            ),
        )
    } else {
        (true, None)
    };
    let (model_ready, _label, model_unavailable_reason) = if writable {
        if let Some(host) = registry.companion_authoring() {
            host.model_status(identity, document_id).await
        } else {
            (
                false,
                None,
                Some("Authoring host is unavailable on the computer.".into()),
            )
        }
    } else {
        (false, None, None)
    };
    Ok(Response::ConversationStatus {
        document: doc_ref,
        live,
        total_entries,
        document_modified: meta.modified,
        document_etag,
        writable,
        read_only_reason,
        model_ready,
        model_unavailable_reason,
    })
}

const MAX_THUMBNAIL_DATA_URL_BYTES: usize = 64 * 1024;

pub(crate) fn attachment_magic_matches_mime(bytes: &[u8], mime_type: &str) -> bool {
    let Ok(format) = image::guess_format(bytes) else {
        return false;
    };
    matches!(
        (format, mime_type),
        (image::ImageFormat::Png, "image/png")
            | (image::ImageFormat::Jpeg, "image/jpeg")
            | (image::ImageFormat::Gif, "image/gif")
            | (image::ImageFormat::WebP, "image/webp")
            | (image::ImageFormat::Bmp, "image/bmp")
            | (image::ImageFormat::Tiff, "image/tiff")
    )
}

fn project_conversation_sources(
    sources_store: &crate::local_sources::LocalSourceStore,
    document_id: &str,
    ref_designs: &HashMap<String, String>,
) -> Vec<ConversationSource> {
    let Ok(labelled) = sources_store.list_labelled(document_id) else {
        return Vec::new();
    };
    let recent_image_ids: std::collections::HashSet<String> = labelled
        .sources
        .iter()
        .filter(|s| s.kind == "image")
        .rev()
        .take(12)
        .map(|s| s.id.clone())
        .collect();
    labelled
        .sources
        .into_iter()
        .map(|src| {
            let ref_doc_id = src
                .path
                .strip_prefix("document://library/")
                .map(str::to_string);
            let ref_design = ref_doc_id
                .as_deref()
                .and_then(|id| ref_designs.get(id).cloned());
            let thumbnail_data_url = if src.kind == "image" && recent_image_ids.contains(&src.id) {
                build_image_thumbnail_data_url(sources_store, document_id, &src.id)
            } else {
                None
            };
            ConversationSource {
                id: src.id,
                kind: src.kind.clone(),
                label: src.name.clone(),
                path: (!src.path.starts_with("document://library/")
                    && !src.path.starts_with("folder://library/"))
                .then_some(src.path),
                in_context: src.in_context,
                reference_document_id: ref_doc_id,
                reference_title: if src.kind == "document" {
                    Some(src.name)
                } else {
                    None
                },
                reference_design: ref_design,
                reference_status: src.unavailable_reason,
                thumbnail_data_url,
            }
        })
        .collect()
}

fn build_image_thumbnail_data_url(
    sources_store: &crate::local_sources::LocalSourceStore,
    document_id: &str,
    source_id: &str,
) -> Option<String> {
    let (_, bytes) = sources_store
        .managed_content_for_user(document_id, source_id)
        .ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let thumb = img.thumbnail(320, 320);
    let mut encoded = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 75);
    encoder.encode_image(&thumb).ok()?;
    use base64::Engine as _;
    let data_url = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&encoded)
    );
    (data_url.len() <= MAX_THUMBNAIL_DATA_URL_BYTES).then_some(data_url)
}

fn extract_document_mentions(
    text: &str,
    sources: &[ConversationSource],
) -> Vec<ConversationMention> {
    let mut out = Vec::new();
    for src in sources {
        if let Some(ref doc_id) = src.reference_document_id {
            let title = src.reference_title.as_deref().unwrap_or(&src.label);
            if !title.is_empty() && text.contains(&format!("@{title}")) {
                out.push(ConversationMention {
                    id: doc_id.clone(),
                    title: title.to_string(),
                });
            }
        }
    }
    out
}

fn parse_usage_bucket(v: Option<&serde_json::Value>) -> Option<ConversationUsageBucket> {
    let obj = v?.as_object()?;
    Some(ConversationUsageBucket {
        coverage: obj.get("coverage")?.as_str()?.to_string(),
        known: obj.get("known").and_then(|x| x.as_u64()),
    })
}

fn parse_usage_summary(value: &serde_json::Value) -> Option<ConversationUsageSummary> {
    let obj = value.as_object()?;
    let answer = obj.get("answer").and_then(|v| v.as_object());
    let doc = obj.get("document").and_then(|v| v.as_object());
    Some(ConversationUsageSummary {
        tokens: obj.get("tokens").and_then(|v| v.as_u64()),
        cached: obj.get("cached").and_then(|v| v.as_u64()),
        reused: obj.get("reused").and_then(|v| v.as_u64()),
        read_ms: obj.get("read_ms").and_then(|v| v.as_u64()),
        write_ms: obj.get("write_ms").and_then(|v| v.as_u64()),
        context_used: obj.get("context_used").and_then(|v| v.as_u64()),
        context_window: obj.get("context_window").and_then(|v| v.as_u64()),
        document_tokens: doc.and_then(|d| d.get("tokens")).and_then(|v| v.as_u64()),
        document_coverage: doc
            .and_then(|d| d.get("coverage"))
            .and_then(|v| v.as_str())
            .map(str::to_string),
        answer_input: parse_usage_bucket(answer.and_then(|a| a.get("input"))),
        answer_thinking: parse_usage_bucket(answer.and_then(|a| a.get("thinking"))),
        answer_cache: parse_usage_bucket(answer.and_then(|a| a.get("cache"))),
        answer_output: parse_usage_bucket(answer.and_then(|a| a.get("output"))),
    })
}

#[allow(clippy::too_many_arguments)]
fn write_entered_blocking(
    registry: &IdentityRegistry,
    identity: &str,
    store: &DocumentStore,
    peers: &PeerStore,
    reader_entries: &crate::reader_entries::ReaderEntries,
    source: Source,
    document_id: &str,
    received_ms: u64,
    sent_ms: u64,
    ops: &[EnteredStateOp],
) -> Result<(Vec<EnteredOutcome>, bool, Option<String>)> {
    let not_found = || {
        ops.iter()
            .map(|op| EnteredOutcome::refused(&op.id, "not-found"))
            .collect::<Vec<_>>()
    };
    match source {
        Source::Publication => Ok((
            ops.iter()
                .map(|op| EnteredOutcome::refused(&op.id, "not-writable"))
                .collect(),
            false,
            None,
        )),
        Source::Local => {
            let meta = match store.read_meta(document_id) {
                Ok(meta) => meta,
                Err(StoreError::NotFound) => return Ok((not_found(), false, None)),
                Err(_) => return Err(Error("Cannot read document")),
            };
            if !meta.immutable {
                let report = store
                    .update_state_entered_with_hook(document_id, received_ms, sent_ms, ops, || {
                        registry.bump_entry_token(identity, document_id);
                    })
                    .map_err(|_| Error("Cannot save document entries"))?;
                Ok((report.outcomes, report.stored, report.body_html))
            } else {
                let doc = store
                    .read(document_id)
                    .map_err(|_| Error("Cannot read received document"))?;
                let key = crate::reader_entries::entry_key_for_document(&doc);
                let (outcomes, stored) = reader_entries
                    .write_entered(&key, &doc.body_html, received_ms, sent_ms, ops)
                    .map_err(|_| Error("Cannot save document entries"))?;
                if stored {
                    registry.bump_entry_token(identity, document_id);
                }
                Ok((outcomes, stored, None))
            }
        }
        Source::Inbox => {
            let exists = peers
                .list_inbox()
                .map_err(|_| Error("Cannot list Inbox"))?
                .into_iter()
                .any(|item| item.name == document_id);
            if !exists {
                return Ok((not_found(), false, None));
            }
            let bytes = peers
                .read_inbox(document_id)
                .map_err(|_| Error("Cannot read Inbox document"))?;
            let html =
                String::from_utf8(bytes).map_err(|_| Error("Inbox document is not UTF-8"))?;
            let key = crate::reader_entries::entry_key_for_inbox(document_id, html.as_bytes());
            let (outcomes, stored) = reader_entries
                .write_entered(&key, &html, received_ms, sent_ms, ops)
                .map_err(|_| Error("Cannot save document entries"))?;
            if stored {
                registry.bump_entry_token(identity, document_id);
            }
            Ok((outcomes, stored, None))
        }
    }
}

fn read_reader_state(
    identity: &str,
    store: &DocumentStore,
    peers: &PeerStore,
    reader_entries: &crate::reader_entries::ReaderEntries,
    source: Source,
    document_id: &str,
) -> Result<Response> {
    if matches!(source, Source::Local | Source::Publication)
        && DocumentStore::check_id(document_id).is_err()
    {
        return Err(unavailable());
    }
    let state = match source {
        Source::Local => {
            let doc = store.read(document_id).map_err(|_| unavailable())?;
            if doc.meta.immutable {
                let key = crate::reader_entries::entry_key_for_document(&doc);
                let view = reader_entries
                    .view(&key, &doc.body_html)
                    .map_err(|_| Error("Cannot read recipient entries"))?;
                Some(view.state)
            } else {
                None
            }
        }
        Source::Inbox => {
            let exists = peers
                .list_inbox()
                .map_err(|_| Error("Cannot list Inbox"))?
                .into_iter()
                .any(|item| item.name == document_id);
            if !exists {
                return Err(unavailable());
            }
            let bytes = peers
                .read_inbox(document_id)
                .map_err(|_| Error("Cannot read Inbox document"))?;
            let html =
                String::from_utf8(bytes).map_err(|_| Error("Inbox document is not UTF-8"))?;
            let key = crate::reader_entries::entry_key_for_inbox(document_id, html.as_bytes());
            let view = reader_entries
                .view(&key, &html)
                .map_err(|_| Error("Cannot read recipient entries"))?;
            Some(view.state)
        }
        Source::Publication => {
            store.read_meta(document_id).map_err(|_| unavailable())?;
            None
        }
    };
    Ok(Response::ReaderState {
        document: DocumentRef {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
        },
        state,
    })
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

    #[tokio::test(flavor = "current_thread")]
    async fn ut_pap_1108_entry_write_variants_concurrency_and_entry_tokens() {
        // CONFORMANCE: REQ-PAP-432 / UT-PAP-1108
        // COUNTEREXAMPLE: a write falls back to the selected identity's store,
        // alters bytes outside the state element, drops concurrent updates on a
        // non-selected identity, or changes the entry token on a no-op write.
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let first = registry.current();
        let second = registry.create("Second").await.unwrap();
        let retired_id = registry.create("Retired").await.unwrap();

        // Working & archived mutable documents in `second` (non-selected).
        let (_, second_store, _) = registry
            .companion_write_target(&second.fingerprint)
            .unwrap()
            .unwrap();
        let working = second_store
            .create("Working form", "plain", "body{color:navy}")
            .unwrap();
        second_store
            .update(
                &working.id,
                None,
                Some(
                    r#"<script type="application/json" data-papyrus-state>{"keep":1,"drop":2}</script><p>Body text</p>"#,
                ),
                "body{color:navy}",
                None,
            )
            .unwrap();
        let archived = second_store
            .create("Archived form", "plain", "body{color:navy}")
            .unwrap();
        second_store
            .update(
                &archived.id,
                None,
                Some(
                    r#"<script type="application/json" data-papyrus-state>{"keep":1,"drop":2}</script><p>Archived body</p>"#,
                ),
                "body{color:navy}",
                None,
            )
            .unwrap();
        second_store.set_archived(&archived.id, true, None).unwrap();

        // Published version in `first`.
        let pub_meta = first
            .store
            .create("Published", "plain", "body{color:teal}")
            .unwrap();
        first
            .store
            .update(
                &pub_meta.id,
                None,
                Some(r#"<script type="application/json" data-papyrus-state>{"a":1}</script><p>Signed</p>"#),
                "body{color:teal}",
                None,
            )
            .unwrap();
        let working_html_for_pub = first.store.standalone_html(&pub_meta.id).unwrap();
        let canonical = crate::share::canonical_html(&working_html_for_pub);
        let ledger_entry = first
            .ledger
            .record(
                &first.identity,
                &pub_meta.id,
                canonical.as_bytes(),
                "2026-11-20T10:00:00Z".into(),
            )
            .unwrap();
        let artifact = crate::ledger::proof::embed(&canonical, &ledger_entry).unwrap();
        first
            .store
            .write_published(&pub_meta.id, ledger_entry.index, &artifact)
            .unwrap();

        // Received document with open `hours` and locked `vat`, in both `local` and `inbox` of `first`.
        let open_body = r#"<script type="application/json" data-papyrus-state>{"hours":1,"vat":8.1}</script><td data-papyrus-open="hours">1</td><td data-papyrus-locked>8.1</td>"#;
        let rx_src = second_store.create("Received doc", "plain", "").unwrap();
        second_store
            .update(&rx_src.id, None, Some(open_body), "", None)
            .unwrap();
        let rx_html = second_store.standalone_html(&rx_src.id).unwrap();
        let rx_canon = crate::share::canonical_html(&rx_html);
        let second_identity = Arc::new(
            crate::ledger::identity::NodeIdentity::load_established(
                &dir.path()
                    .join("identities/profiles")
                    .join(&second.fingerprint)
                    .join("node.key"),
            )
            .unwrap(),
        );
        let rx_entry = crate::ledger::Ledger::for_identity(
            dir.path()
                .join("identities/profiles")
                .join(&second.fingerprint)
                .join("ledger.jsonl"),
            second_identity.clone(),
        )
        .record(
            &second_identity,
            &rx_src.id,
            rx_canon.as_bytes(),
            "2026-11-20T10:00:00Z".into(),
        )
        .unwrap();
        let rx_artifact = crate::ledger::proof::embed(&rx_canon, &rx_entry).unwrap();
        let imported = first
            .store
            .import_received(rx_artifact.as_bytes(), "plain", "")
            .unwrap();
        let imported_before = first.store.standalone_html(&imported.id).unwrap();
        let imported_pkg_bytes =
            std::fs::read(first.store.package_dir(&imported.id).join("received.html")).unwrap();
        crate::p2p::PeerStore::new(first.profile_dir.clone()).unwrap();
        let inbox_name = format!("{}.html", rx_entry.content_hash);
        let inbox_row = crate::p2p::ReceivedArtifact {
            line: None,
            name: inbox_name.clone(),
            document_id: rx_src.id.clone(),
            author: second.fingerprint.clone(),
            index: rx_entry.index,
            version: None,
            title: String::new(),
            timestamp: rx_entry.timestamp.clone(),
            received_at: "2026-11-20T10:05:00Z".into(),
            bytes: rx_artifact.len(),
            drop_return: None,
        };
        std::fs::write(
            first.profile_dir.join("inbox").join(&inbox_name),
            &rx_artifact,
        )
        .unwrap();
        std::fs::write(
            first.profile_dir.join("inbox/index.json"),
            serde_json::to_vec(&vec![inbox_row]).unwrap(),
        )
        .unwrap();

        // Retire `retired_id`.
        let backup = registry.backup(&retired_id.fingerprint).unwrap();
        let digest = registry
            .verify_backup(
                &retired_id.fingerprint,
                backup.export.backup.as_bytes(),
                &backup.export.recovery_code,
            )
            .unwrap();
        registry
            .retire(
                &retired_id.fingerprint,
                "UNDERSTOOD",
                crate::identities::RetireEvidence::VerifiedBackup { digest },
            )
            .await
            .unwrap();

        let library = DesktopLibrary(Arc::downgrade(&registry));
        let op_set = |id: &str, path: &[&str], val: serde_json::Value, entered_ms: u64| {
            papyrus_companion::WriteOperation {
                id: id.into(),
                op: papyrus_companion::StateOp::Set,
                path: path.iter().map(|s| s.to_string()).collect(),
                value: Some(val),
                entered_ms,
            }
        };
        let op_del = |id: &str, path: &[&str], entered_ms: u64| papyrus_companion::WriteOperation {
            id: id.into(),
            op: papyrus_companion::StateOp::Delete,
            path: path.iter().map(|s| s.to_string()).collect(),
            value: None,
            entered_ms,
        };

        // Step (1): Working and archived mutable documents.
        let now = crate::document_state::entered::now_ms();
        for doc_id in [&working.id, &archived.id] {
            let before_standalone = second_store.standalone_html(doc_id).unwrap();
            let before_doc = second_store.read(doc_id).unwrap();
            let Response::StateWritten { outcomes, .. } = library
                .write(WriteRequest {
                    identity: second.fingerprint.clone(),
                    source: Source::Local,
                    document_id: doc_id.clone(),
                    sent_ms: now,
                    operations: vec![
                        op_set("s1", &["keep"], serde_json::json!(99), now - 50),
                        op_del("d1", &["drop"], now - 20),
                    ],
                })
                .await
                .unwrap()
            else {
                panic!("expected StateWritten");
            };
            assert_eq!(
                outcomes,
                vec![WriteOutcome::saved("s1"), WriteOutcome::saved("d1")]
            );
            let after_standalone = second_store.standalone_html(doc_id).unwrap();
            let after_doc = second_store.read(doc_id).unwrap();
            assert_eq!(
                crate::tools::strip_state(&after_doc.body_html),
                crate::tools::strip_state(&before_doc.body_html)
            );
            assert_eq!(
                crate::tools::strip_state(&after_standalone),
                crate::tools::strip_state(&before_standalone)
            );
            let state: serde_json::Value =
                serde_json::from_str(&crate::tools::state_json(&after_doc.body_html).unwrap())
                    .unwrap();
            assert_eq!(state, serde_json::json!({"keep": 99}));
            let history = second_store.history_envelope(doc_id).unwrap();
            assert_eq!(
                history.history.undo.as_ref().map(|u| u.kind),
                Some(crate::store::HistoryKind::State)
            );
            let times =
                crate::document_state::entered::load_file(&second_store.entry_times_dir(), doc_id);
            assert!(times.paths.contains_key(r#"["keep"]"#));
            assert!(times.paths.contains_key(r#"["drop"]"#));

            // Step (6): Replay with same ids leaves bytes and history unchanged.
            let before_replay_bytes = second_store.standalone_html(doc_id).unwrap();
            let Response::StateWritten { outcomes, .. } = library
                .write(WriteRequest {
                    identity: second.fingerprint.clone(),
                    source: Source::Local,
                    document_id: doc_id.clone(),
                    sent_ms: now + 10,
                    operations: vec![
                        op_set("s1", &["keep"], serde_json::json!(99), now - 50),
                        op_del("d1", &["drop"], now - 20),
                    ],
                })
                .await
                .unwrap()
            else {
                panic!("expected StateWritten");
            };
            assert_eq!(
                outcomes,
                vec![WriteOutcome::saved("s1"), WriteOutcome::saved("d1")]
            );
            assert_eq!(
                second_store.standalone_html(doc_id).unwrap(),
                before_replay_bytes
            );
        }

        // Step (7): Selected identity unchanged; concurrent writes on non-selected doc both land.
        assert_eq!(registry.current().fingerprint, first.fingerprint);
        let (r1, r2) = tokio::join!(
            library.write(WriteRequest {
                identity: second.fingerprint.clone(),
                source: Source::Local,
                document_id: working.id.clone(),
                sent_ms: now + 20,
                operations: vec![op_set("c1", &["c1"], serde_json::json!(1), now + 20)],
            }),
            library.write(WriteRequest {
                identity: second.fingerprint.clone(),
                source: Source::Local,
                document_id: working.id.clone(),
                sent_ms: now + 20,
                operations: vec![op_set("c2", &["c2"], serde_json::json!(2), now + 20)],
            })
        );
        assert!(matches!(r1.unwrap(), Response::StateWritten { .. }));
        assert!(matches!(r2.unwrap(), Response::StateWritten { .. }));
        let merged_state: serde_json::Value = serde_json::from_str(
            &crate::tools::state_json(&second_store.read(&working.id).unwrap().body_html).unwrap(),
        )
        .unwrap();
        assert_eq!(merged_state["c1"], 1);
        assert_eq!(merged_state["c2"], 2);

        // Step (2): Received document (local + inbox): open saved, locked refused, package byte-identical.
        let rx_token_before = registry.entry_token(&first.fingerprint, &imported.id);
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: imported.id.clone(),
                sent_ms: now + 30,
                operations: vec![
                    op_set("rx1", &["hours"], serde_json::json!(7), now + 30),
                    op_set("rx2", &["vat"], serde_json::json!(0), now + 30),
                ],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(
            outcomes,
            vec![
                WriteOutcome::saved("rx1"),
                WriteOutcome::refused("rx2", crate::reader_entries::LOCKED_REASON),
            ]
        );
        assert_ne!(
            registry.entry_token(&first.fingerprint, &imported.id),
            rx_token_before
        );
        assert_eq!(
            first.store.standalone_html(&imported.id).unwrap(),
            imported_before
        );
        assert_eq!(
            std::fs::read(first.store.package_dir(&imported.id).join("received.html")).unwrap(),
            imported_pkg_bytes
        );

        // Inbox write on the same origin shares the entry key and succeeds for open slice.
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Inbox,
                document_id: inbox_name.clone(),
                sent_ms: now + 40,
                operations: vec![
                    op_set("ib1", &["hours"], serde_json::json!(9), now + 40),
                    op_set("ib2", &["vat"], serde_json::json!(0), now + 40),
                ],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(
            outcomes,
            vec![
                WriteOutcome::saved("ib1"),
                WriteOutcome::refused("ib2", crate::reader_entries::LOCKED_REASON),
            ]
        );

        // Step (9): ReaderState returns applied entries for received doc & inbox, null for others.
        let Response::ReaderState { state, .. } = library
            .read(Request::ReaderState {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: imported.id.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected ReaderState");
        };
        assert_eq!(state, Some(serde_json::json!({"hours": 9, "vat": 8.1})));
        let Response::ReaderState { state, .. } = library
            .read(Request::ReaderState {
                identity: first.fingerprint.clone(),
                source: Source::Inbox,
                document_id: inbox_name.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected ReaderState");
        };
        assert_eq!(state, Some(serde_json::json!({"hours": 9, "vat": 8.1})));
        let Response::ReaderState { state, .. } = library
            .read(Request::ReaderState {
                identity: second.fingerprint.clone(),
                source: Source::Local,
                document_id: working.id.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected ReaderState");
        };
        assert_eq!(state, None);

        // Step (3): Published, retired, missing doc (including id in other identity), invalid id/identity.
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Publication,
                document_id: pub_meta.id.clone(),
                sent_ms: now,
                operations: vec![op_set("p1", &["a"], serde_json::json!(2), now)],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes, vec![WriteOutcome::refused("p1", "not-writable")]);
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: retired_id.fingerprint.clone(),
                source: Source::Local,
                document_id: working.id.clone(),
                sent_ms: now,
                operations: vec![op_set("r1", &["a"], serde_json::json!(2), now)],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes, vec![WriteOutcome::refused("r1", "not-writable")]);
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: working.id.clone(), // exists in `second`, not `first`!
                sent_ms: now,
                operations: vec![op_set("m1", &["a"], serde_json::json!(2), now)],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes, vec![WriteOutcome::refused("m1", "not-found")]);
        assert_eq!(
            library
                .write(WriteRequest {
                    identity: first.fingerprint.clone(),
                    source: Source::Local,
                    document_id: "../bad".into(),
                    sent_ms: now,
                    operations: vec![op_set("x1", &["a"], serde_json::json!(1), now)],
                })
                .await
                .unwrap(),
            Response::Refused
        );
        assert_eq!(
            library
                .write(WriteRequest {
                    identity: "00".repeat(32),
                    source: Source::Local,
                    document_id: working.id.clone(),
                    sent_ms: now,
                    operations: vec![op_set("x1", &["a"], serde_json::json!(1), now)],
                })
                .await
                .unwrap(),
            Response::Refused
        );

        // Step (4) & (5) & (10): Partial batch refusal ([valid, scalar-traversal, valid]) + size limit + token unchanged on zero-stored batch.
        let editable = first.store.create("Editable", "plain", "").unwrap();
        first
            .store
            .update(
                &editable.id,
                None,
                Some(r#"<script type="application/json" data-papyrus-state>{"scalar":1}</script><p>x</p>"#),
                "",
                None,
            )
            .unwrap();
        let tok0 = registry.entry_token(&first.fingerprint, &editable.id);
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                sent_ms: now + 50,
                operations: vec![
                    op_set("v1", &["good1"], serde_json::json!(1), now + 50),
                    op_set("bad", &["scalar", "nested"], serde_json::json!(2), now + 50),
                    op_set("v2", &["good2"], serde_json::json!(3), now + 50),
                ],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes[0], WriteOutcome::saved("v1"));
        assert!(matches!(
            &outcomes[1],
            WriteOutcome {
                id,
                outcome: papyrus_companion::OutcomeStatus::Refused,
                reason: Some(r),
            } if id == "bad" && r.contains("non-object")
        ));
        assert_eq!(outcomes[2], WriteOutcome::saved("v2"));
        let tok1 = registry.entry_token(&first.fingerprint, &editable.id);
        assert_ne!(tok1, tok0);

        // Step (8): Editor route writes `good1`, then older phone entry is superseded, token unchanged; clear_state supersedes all.
        let ver = first.store.version_token(&editable.id).unwrap();
        first
            .store
            .update_state(
                &editable.id,
                &[StateOperation::Set {
                    path: vec!["good1".into()],
                    value: serde_json::json!("desktop"),
                }],
                &ver,
                |_| Ok(String::new()),
            )
            .unwrap();
        let now_after = crate::document_state::entered::now_ms();
        let older = now_after.saturating_sub(10_000);
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                sent_ms: now_after,
                operations: vec![op_set(
                    "old1",
                    &["good1"],
                    serde_json::json!("phone"),
                    older,
                )],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes, vec![WriteOutcome::superseded("old1")]);
        assert_eq!(registry.entry_token(&first.fingerprint, &editable.id), tok1);

        let ver = first.store.version_token(&editable.id).unwrap();
        first
            .store
            .clear_state(&editable.id, &ver, |_| Ok(String::new()))
            .unwrap();
        let now_clear = crate::document_state::entered::now_ms();
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                sent_ms: now_clear,
                operations: vec![op_set(
                    "old2",
                    &["good2"],
                    serde_json::json!("phone"),
                    now_clear.saturating_sub(10_000),
                )],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes, vec![WriteOutcome::superseded("old2")]);

        // Step (5): Size limit refusal on second operation while first succeeds.
        let big_str = "x".repeat(crate::store::MAX_DOCUMENT_BYTES);
        let now2 = crate::document_state::entered::now_ms();
        let Response::StateWritten { outcomes, .. } = library
            .write(WriteRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                sent_ms: now2,
                operations: vec![
                    op_set("small", &["ok"], serde_json::json!(1), now2),
                    op_set("huge", &["too_big"], serde_json::json!(big_str), now2),
                ],
            })
            .await
            .unwrap()
        else {
            panic!("expected StateWritten");
        };
        assert_eq!(outcomes[0], WriteOutcome::saved("small"));
        assert!(matches!(
            &outcomes[1],
            WriteOutcome {
                id,
                outcome: papyrus_companion::OutcomeStatus::Refused,
                reason: Some(r),
            } if id == "huge" && r.contains("bytes")
        ));
    }

    #[tokio::test]
    async fn ut_pap_1167_entry_token_bumped_before_document_lock_release() {
        // CONFORMANCE: REQ-PAP-432 / UT-PAP-1167
        // COUNTEREXAMPLE: update_state_entered releases the per-document lock before the entry token is bumped, so a concurrent update_state observing StaleDocument reads the pre-write entry token.
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let first = registry.current();
        let doc = first.store.create("LockOrderDoc", "plain", "").unwrap();
        first
            .store
            .update(
                &doc.id,
                None,
                Some(r#"<script type="application/json" data-papyrus-state>{}</script><p>x</p>"#),
                "",
                None,
            )
            .unwrap();
        let peers = PeerStore {
            root: dir.path().join("peers"),
            lock: Arc::new(Mutex::new(())),
        };
        let token_before = registry.entry_token(&first.fingerprint, &doc.id);
        let now = crate::document_state::entered::now_ms();

        // Invariant 1: update_state_entered_with_hook runs its hook while lock_doc is still held.
        let mut hook_observed_held = false;
        let lock = first.store.lock_doc(&doc.id);
        let ops_hook = vec![EnteredStateOp {
            id: "op-lock-1".to_string(),
            state_op: StateOperation::Set {
                path: vec!["fieldA".to_string()],
                value: serde_json::json!("in-lock"),
            },
            entered_ms: now,
        }];
        let hook_report = first
            .store
            .update_state_entered_with_hook(&doc.id, now, now, &ops_hook, || {
                hook_observed_held = lock.try_lock().is_err();
                registry.bump_entry_token(&first.fingerprint, &doc.id);
            })
            .unwrap();
        assert!(hook_report.stored);
        assert!(
            hook_observed_held,
            "on_committed hook must run while the per-document lock is still held"
        );
        let token_after_hook = registry.entry_token(&first.fingerprint, &doc.id);
        assert_ne!(token_after_hook, token_before);

        // Invariant 2: write_entered_blocking returns with entry_token already bumped.
        let ops_blocking = vec![EnteredStateOp {
            id: "op-lock-2".to_string(),
            state_op: StateOperation::Set {
                path: vec!["fieldA".to_string()],
                value: serde_json::json!("from-phone"),
            },
            entered_ms: now + 10,
        }];
        let (_, stored, _) = write_entered_blocking(
            &registry,
            &first.fingerprint,
            &first.store,
            &peers,
            &first.reader_entries,
            Source::Local,
            &doc.id,
            now + 10,
            now + 10,
            &ops_blocking,
        )
        .unwrap();
        assert!(stored);
        let token_after_blocking = registry.entry_token(&first.fingerprint, &doc.id);
        assert_ne!(
            token_after_blocking, token_after_hook,
            "entry_token must already be bumped before write_entered_blocking returns"
        );

        // Invariant 3: a superseded batch neither invokes the hook nor changes entry_token.
        let mut hook_called_on_superseded = false;
        let superseded_ops = vec![EnteredStateOp {
            id: "op-lock-stale".to_string(),
            state_op: StateOperation::Set {
                path: vec!["fieldA".to_string()],
                value: serde_json::json!("stale"),
            },
            entered_ms: now.saturating_sub(1_000),
        }];
        let stale_report = first
            .store
            .update_state_entered_with_hook(&doc.id, now + 20, now + 20, &superseded_ops, || {
                hook_called_on_superseded = true;
                registry.bump_entry_token(&first.fingerprint, &doc.id);
            })
            .unwrap();
        assert!(!stale_report.stored);
        assert!(!hook_called_on_superseded);
        assert_eq!(
            registry.entry_token(&first.fingerprint, &doc.id),
            token_after_blocking
        );

        let (_, stored_superseded, _) = write_entered_blocking(
            &registry,
            &first.fingerprint,
            &first.store,
            &peers,
            &first.reader_entries,
            Source::Local,
            &doc.id,
            now + 30,
            now + 30,
            &superseded_ops,
        )
        .unwrap();
        assert!(!stored_superseded);
        assert_eq!(
            registry.entry_token(&first.fingerprint, &doc.id),
            token_after_blocking
        );
    }

    #[tokio::test]
    async fn ut_pap_1156_subscribe_document_catchup_and_coalesced_push() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // COUNTEREXAMPLE: CompanionLibrary::subscribe_document misses stale known_sha256 catch-up or fails to push on DocumentChanged.
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(
            IdentityRegistry::start(dir.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let first = registry.current();
        let editable = first.store.create("PushDoc", "plain", "").unwrap();
        let v0 = first.store.version_token(&editable.id).unwrap();
        first
            .store
            .update(&editable.id, None, Some("<p>Initial</p>"), "", Some(&v0))
            .unwrap();
        let library = DesktopLibrary(Arc::downgrade(&registry));

        let standalone0 = first.store.standalone_html(&editable.id).unwrap();
        let sha0 = doc_sha256_hex(standalone0.as_bytes());

        // Matching known_sha256 sends no false catch-up, then pushes when updated.
        let mut rx_match = library
            .subscribe_document(SubscribeDocumentRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                known_sha256: Some(sha0.clone()),
            })
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(80), rx_match.recv())
                .await
                .is_err(),
            "matching known_sha256 must stay idle"
        );

        let v1 = first.store.version_token(&editable.id).unwrap();
        first
            .store
            .update(&editable.id, None, Some("<p>Updated</p>"), "", Some(&v1))
            .unwrap();
        let standalone1 = first.store.standalone_html(&editable.id).unwrap();
        let sha1 = doc_sha256_hex(standalone1.as_bytes());
        registry.publish_document_event(
            &first.fingerprint,
            "local",
            &editable.id,
            DocumentEventKind::DocumentChanged,
            Some(doc_sha256_hex(b"<p>Updated</p>")),
            None,
        );

        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), rx_match.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.event, "document_changed");
        assert_eq!(frame.sha256.as_deref(), Some(sha1.as_str()));

        // Issue #2414 / UT-PAP-1157: ConversationUpdated pushes independently without triggering document_changed.
        registry.publish_document_event(
            &first.fingerprint,
            "local",
            &editable.id,
            DocumentEventKind::ConversationUpdated,
            None,
            None,
        );
        let conv_frame = tokio::time::timeout(std::time::Duration::from_secs(2), rx_match.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conv_frame.event, "conversation_updated");
        assert_eq!(conv_frame.sha256, None);

        // Stale known_sha256 gets an immediate catch-up frame.
        let mut rx_stale = library
            .subscribe_document(SubscribeDocumentRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                known_sha256: Some(sha0),
            })
            .await
            .unwrap();
        let catchup = tokio::time::timeout(std::time::Duration::from_secs(2), rx_stale.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(catchup.event, "document_changed");
        assert_eq!(catchup.sha256.as_deref(), Some(sha1.as_str()));
    }

    #[tokio::test]
    async fn ut_pap_1157_attach_image_magic_bytes_idempotency_and_thumbnail() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1157
        // COUNTEREXAMPLE: a PNG declared as image/jpeg or SVG passes attach_image, duplicate ingestion_key duplicates sources, or thumbnail_data_url is missing on read_conversation.
        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(
            IdentityRegistry::start(root.path(), Transport::Disabled)
                .await
                .unwrap(),
        );
        let first = registry.current();
        let editable = first.store.create("Photo Doc", "<p>Body</p>", "").unwrap();
        let library = DesktopLibrary(Arc::downgrade(&registry));

        let mut png_bytes = Vec::new();
        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([200, 90, 50]));
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();

        // Reject spoofed MIME and SVG bytes.
        assert!(library
            .attach_image(ConversationAttachImageRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                name: "spoof.jpg".into(),
                mime_type: "image/jpeg".into(),
                ingestion_key: "key-spoof".into(),
                bytes: png_bytes.clone(),
            })
            .await
            .is_err());
        assert!(!attachment_magic_matches_mime(
            b"<svg xmlns='http://www.w3.org/2000/svg'></svg>",
            "image/png"
        ));

        // Accept valid PNG and deduplicate repeated ingestion_key.
        let first_resp = library
            .attach_image(ConversationAttachImageRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                name: "photo.png".into(),
                mime_type: "image/png".into(),
                ingestion_key: "msg-1:0".into(),
                bytes: png_bytes.clone(),
            })
            .await
            .unwrap();
        let second_resp = library
            .attach_image(ConversationAttachImageRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                name: "photo.png".into(),
                mime_type: "image/png".into(),
                ingestion_key: "msg-1:0".into(),
                bytes: png_bytes,
            })
            .await
            .unwrap();
        let attached_id = match (first_resp, second_resp) {
            (
                Response::ConversationImageAttached { source_id: id1, .. },
                Response::ConversationImageAttached { source_id: id2, .. },
            ) => {
                assert_eq!(id1, id2, "repeated ingestion_key must deduplicate");
                id1
            }
            other => panic!("unexpected attach response: {other:?}"),
        };

        // read_conversation projects bounded JPEG thumbnail_data_url on both entries and sources.
        let conv = library
            .read(Request::ConversationRead {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                offset: 0,
                limit: Some(50),
            })
            .await
            .unwrap();
        let Response::Conversation {
            entries, sources, ..
        } = conv
        else {
            panic!("expected Conversation response");
        };
        assert_eq!(sources.len(), 1);
        assert!(sources[0].in_context);
        assert!(sources[0]
            .thumbnail_data_url
            .as_deref()
            .is_some_and(|t| t.starts_with("data:image/jpeg;base64,")));
        let attached = entries
            .iter()
            .find(|e| e.kind == "attached_source")
            .expect("attached_source entry missing");
        let thumb = attached
            .thumbnail_data_url
            .as_deref()
            .expect("thumbnail_data_url missing");
        assert!(thumb.starts_with("data:image/jpeg;base64,"));
        assert!(thumb.len() <= MAX_THUMBNAIL_DATA_URL_BYTES);

        // manage_source moves image to Parking (retaining thumbnail), back to Context, and removes it.
        let parked = library
            .manage_source(ConversationManageSourceRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                source_id: attached_id.clone(),
                action: ConversationSourceAction::MoveToParking,
            })
            .await
            .unwrap();
        match parked {
            Response::ConversationSourcesUpdated { sources, .. } => {
                assert_eq!(sources.len(), 1);
                assert!(!sources[0].in_context);
                assert!(sources[0]
                    .thumbnail_data_url
                    .as_deref()
                    .is_some_and(|t| t.starts_with("data:image/jpeg;base64,")));
            }
            other => panic!("expected ConversationSourcesUpdated, got {other:?}"),
        }
        let unparked = library
            .manage_source(ConversationManageSourceRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                source_id: attached_id.clone(),
                action: ConversationSourceAction::MoveToContext,
            })
            .await
            .unwrap();
        match unparked {
            Response::ConversationSourcesUpdated { sources, .. } => {
                assert_eq!(sources.len(), 1);
                assert!(sources[0].in_context);
            }
            other => panic!("expected ConversationSourcesUpdated, got {other:?}"),
        }
        let missing = library
            .manage_source(ConversationManageSourceRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                source_id: "missing-id".into(),
                action: ConversationSourceAction::Remove,
            })
            .await
            .unwrap();
        assert!(matches!(missing, Response::Error { .. }));
        let removed = library
            .manage_source(ConversationManageSourceRequest {
                identity: first.fingerprint.clone(),
                source: Source::Local,
                document_id: editable.id.clone(),
                source_id: attached_id,
                action: ConversationSourceAction::Remove,
            })
            .await
            .unwrap();
        match removed {
            Response::ConversationSourcesUpdated { sources, .. } => {
                assert!(sources.is_empty());
            }
            other => panic!("expected ConversationSourcesUpdated, got {other:?}"),
        }

        // Non-local source is refused.
        let refused_manage = library
            .manage_source(ConversationManageSourceRequest {
                identity: first.fingerprint.clone(),
                source: Source::Inbox,
                document_id: editable.id.clone(),
                source_id: "src-1".into(),
                action: ConversationSourceAction::Remove,
            })
            .await
            .unwrap();
        assert_eq!(refused_manage, Response::Refused);

        let refused = library
            .attach_image(ConversationAttachImageRequest {
                identity: first.fingerprint.clone(),
                source: Source::Inbox,
                document_id: editable.id,
                name: "x.png".into(),
                mime_type: "image/png".into(),
                ingestion_key: "msg-inbox:0".into(),
                bytes: vec![1, 2, 3],
            })
            .await
            .unwrap();
        assert_eq!(refused, Response::Refused);
    }
}
