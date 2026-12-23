/// DET-PAP-203: one incoming-delivery boundary owns listing, opening,
/// importing, and explicit rejection for both delivered documents and reviews.
/// Keeping these routes together prevents the composition root from growing a
/// second route inventory when a delivery decision is added.
fn incoming_delivery_routes() -> Router<AppState> {
    Router::new()
        .merge(delivery_routes())
        .route("/inbox", get(list_inbox))
        .route("/inbox/grouped", get(list_inbox_grouped))
        .route(
            "/inbox/{name}",
            get(read_inbox).delete(reject_inbox_document),
        )
        .route("/inbox/{name}/import", post(import_inbox_document))
        .route("/reviews", get(list_received_reviews))
        .route(
            "/reviews/{envelope_id}",
            get(read_received_review).delete(reject_received_review),
        )
}

/// POST /api/documents/{id}/publish — record the current standalone document
/// as a signed, hash-chained ledger entry (REQ-PAP-012).
/// POST /api/documents/{id}/publish — **freeze** the artifact (REQ-PAP-052).
///
/// The ordering below is the requirement, not an implementation detail:
///   1. assemble the standalone document
///   2. derive the canonical rendering — the exact bytes that will ship
///   3. sign *those* bytes into the ledger
///   4. embed the signed entry as an inert proof block
///   5. write the result once, to `published/<index>.html`
///
/// Nothing later re-derives the artifact. Were it re-derived at send or verify
/// time, changing one character of the attribution banner would retroactively
/// invalidate every document ever published — on every recipient's machine, and
/// indistinguishably from real tampering (DD-031).
#[derive(Default, Deserialize)]
struct PublishQuery {
    expected_version: Option<u64>,
    #[serde(default)]
    expected_unpublished: bool,
}

async fn publish_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Query(query): Query<PublishQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.sensitive_identity().await?;
    if ctx.store.read(&id)?.meta.immutable {
        return Err(ApiError::Store(StoreError::Immutable(id)));
    }
    let expected = optional_expectation(&headers, &ctx.store, &id)?;
    if let Some(token) = expected.as_ref() {
        let _ = ctx.store.standalone_html_if_version(&id, token)?;
    }
    let standalone = standalone_for_delivery(&state, &ctx.store, &id)?;
    let canonical = ctx.sources.canonical_with_references(&id, &standalone)?;

    if query.expected_unpublished && query.expected_version.is_some() {
        return Err(ApiError::BadRequest(
            "publication expectation must be either unpublished or a version".into(),
        ));
    }
    let expectation = if query.expected_unpublished {
        crate::ledger::DocumentVersionExpectation::Unpublished
    } else if let Some(version) = query.expected_version {
        crate::ledger::DocumentVersionExpectation::Version(version)
    } else {
        crate::ledger::DocumentVersionExpectation::Any
    };
    let publication = freeze_publication_guarded(&ctx, &id, &canonical, expectation)?;
    let version = ctx
        .ledger
        .version_for_entry(&publication.entry)
        .map_err(ApiError::Ledger)?;

    let response = Json(json!({
        "index": publication.entry.index,
        "version": version,
        "author": publication.entry.author,
        "content_hash": publication.entry.content_hash,
        "timestamp": publication.entry.timestamp,
        "artifact": publication.path.display().to_string(),
        "export": publication.export.to_json(),
    }))
    .into_response();
    Ok(with_etag(response, &ctx.store.version_token(&id)?))
}

/// Issue #2431 / REQ-PAP-467 / REQ-PAP-356: outcome of creating (or reusing) a
/// document's signed immutable version from Document or Library chat.
#[derive(Debug, Clone)]
pub(crate) struct VersionCreationOutcome {
    pub version: u64,
    pub index: u64,
    pub created: bool,
    pub content_hash: String,
    pub timestamp: String,
    #[allow(dead_code)]
    pub author: String,
    pub export: serde_json::Value,
}

/// Issue #2431 / REQ-PAP-467 / REQ-PAP-356: sign and freeze the current
/// editable document state as the next immutable version, or reuse the latest
/// intact signed version when content is byte-identical.
pub(crate) fn create_document_version_owned(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    expected: Option<&VersionToken>,
) -> Result<VersionCreationOutcome, StoreError> {
    if ctx.store.read(id)?.meta.immutable {
        return Err(StoreError::Immutable(id.to_string()));
    }
    if let Some(token) = expected {
        let _ = ctx.store.standalone_html_if_version(id, token)?;
    }
    let map_err = |err: ApiError| match err {
        ApiError::Store(store_err) => store_err,
        ApiError::Ledger(e) => StoreError::InvalidState(e.to_string()),
        ApiError::Proof(e) => StoreError::InvalidState(e.to_string()),
        ApiError::Source(e) => StoreError::InvalidState(e.to_string()),
        ApiError::Design(e) => StoreError::InvalidState(e.to_string()),
        ApiError::BadRequest(msg)
        | ApiError::PreconditionRequired(msg)
        | ApiError::PayloadTooLarge(msg) => StoreError::InvalidState(msg),
        _ => StoreError::InvalidState("Could not create document version".into()),
    };
    let standalone = standalone_for_delivery(state, &ctx.store, id).map_err(map_err)?;
    let canonical = ctx
        .sources
        .canonical_with_references(id, &standalone)
        .map_err(|e| StoreError::InvalidState(e.to_string()))?;
    let delivery = publication_for_delivery(ctx, id, &canonical).map_err(map_err)?;
    let version = ctx
        .ledger
        .version_for_entry(&delivery.entry)
        .map_err(|e| StoreError::InvalidState(e.to_string()))?;
    Ok(VersionCreationOutcome {
        version,
        index: delivery.entry.index,
        created: delivery.published,
        content_hash: delivery.entry.content_hash,
        timestamp: delivery.entry.timestamp,
        author: delivery.entry.author,
        export: delivery.export.to_json(),
    })
}

struct FrozenPublication {
    entry: crate::ledger::LedgerEntry,
    artifact: String,
    path: std::path::PathBuf,
    /// What the maintained folder export did, if this document keeps one
    /// (SYS-PAP-067). Data, never an error: a folder problem must not be able
    /// to fail, roll back, or invalidate a publication that already exists.
    export: ExportOutcome,
}

/// One delivery channel's resolved signed bytes.
struct DeliveryPublication {
    entry: crate::ledger::LedgerEntry,
    artifact: String,
    /// Whether this delivery froze a new publication rather than reusing one.
    published: bool,
    export: ExportOutcome,
}

// REQ-PAP-347: onward sharing selects original verified bytes, never re-signs them.
fn received_publication_for_delivery(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Result<DeliveryPublication, ApiError> {
    let doc = ctx.store.read(id)?;
    let artifact = doc
        .source_html
        .ok_or_else(|| ApiError::BadRequest("received artifact is missing".into()))?;
    let proof = crate::ledger::proof::verify_presented(artifact.as_bytes());
    if !doc.meta.immutable || proof.verdict != crate::ledger::proof::Verdict::Verified {
        return Err(ApiError::BadRequest(
            "received artifact could not be verified".into(),
        ));
    }
    crate::portable_references::parse(&artifact)?;
    let entry = proof.entry.expect("verified entry");
    let matches = doc.meta.pedigree.as_ref().is_some_and(|p| {
        p.relation == "received"
            && p.root.node == entry.author
            && p.root.document_id == entry.document_id
            && p.root.content_hash == entry.content_hash
    });
    if !matches {
        return Err(ApiError::BadRequest(
            "received provenance does not match its proof".into(),
        ));
    }
    Ok(DeliveryPublication {
        entry,
        artifact,
        published: false,
        export: ExportOutcome::None,
    })
}
fn delivery_version(
    ctx: &crate::identities::IdentityRuntime,
    entry: &crate::ledger::LedgerEntry,
) -> Result<u64, ApiError> {
    if entry.author == ctx.identity.fingerprint() {
        ctx.ledger
            .version_for_entry(entry)
            .map_err(ApiError::Ledger)
    } else {
        Ok(entry.display_version())
    }
}
fn current_publication_for_delivery(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Result<DeliveryPublication, ApiError> {
    if ctx.store.read_meta(id)?.immutable {
        return received_publication_for_delivery(ctx, id);
    }
    let standalone = standalone_for_delivery(state, &ctx.store, id)?;
    let canonical = ctx.sources.canonical_with_references(id, &standalone)?;
    publication_for_delivery(ctx, id, &canonical)
}

/// What one maintained-export attempt did (REQ-PAP-125, DET-PAP-098). Every
/// publishing route carries this beside — never merged into — its own result.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExportOutcome {
    /// No arrangement, or nothing new was frozen.
    None,
    /// The maintained file was written, freshly or in place.
    Written {
        file: String,
        version: u64,
        created: bool,
    },
    /// The file there is not the one Papyrus wrote; it was left alone.
    Refused { file: String },
    /// The folder could not be reached.
    Unavailable { file: String },
    /// The bytes could not be written.
    Failed {
        file: Option<String>,
        message: String,
    },
}

impl ExportOutcome {
    fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            file: None,
            message: message.into(),
        }
    }

    /// Every failing state names the file too, so the editor can say which one
    /// was left alone without a second lookup.
    fn to_json(&self) -> serde_json::Value {
        match self {
            Self::None => json!({ "state": "none" }),
            Self::Written {
                file,
                version,
                created,
            } => json!({
                "state": if *created { "created" } else { "updated" },
                "file": file,
                "version": version,
            }),
            Self::Refused { file } => {
                json!({ "state": "refused", "reason": "foreign_file", "file": file })
            }
            Self::Unavailable { file } => {
                json!({ "state": "unavailable", "reason": "folder_unavailable", "file": file })
            }
            Self::Failed { file, message } => {
                json!({ "state": "failed", "reason": "write_failed", "file": file, "message": message })
            }
        }
    }
}

/// Keep the folder this document maintains current (REQ-PAP-125, DD-071/072).
///
/// Called from the one point where a new publication is frozen, so every
/// channel that freezes — publish, email, download, peer send — updates the
/// folder without any route having to remember to. It returns an outcome for
/// every path and never an error: the signed version is the product, and a
/// folder that has been ejected, renamed, or filled with someone else's file is
/// a condition to report rather than a reason to fail a publication.
fn maintain_export(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    artifact: &str,
    entry: &crate::ledger::LedgerEntry,
) -> ExportOutcome {
    let record = match ctx.exports.for_document(id) {
        Ok(Some(record)) => record,
        Ok(None) => return ExportOutcome::None,
        Err(error) => return ExportOutcome::failed(error.to_string()),
    };
    let Some((directory, file, expected_hash)) = record.maintained() else {
        return ExportOutcome::None;
    };
    let version = match ctx.ledger.version_for_entry(entry) {
        Ok(version) => version,
        Err(error) => return ExportOutcome::failed(error.to_string()),
    };

    let written = crate::store::write_maintained_export(
        std::path::Path::new(directory),
        file,
        expected_hash,
        artifact.as_bytes(),
    );
    match written {
        Ok(
            crate::store::MaintainedWrite::Created(_) | crate::store::MaintainedWrite::Replaced(_),
        ) => {
            let created = matches!(written, Ok(crate::store::MaintainedWrite::Created(_)));
            let hash = crate::ledger::content_hash(artifact.as_bytes());
            // A failure to record is reported as the export's own failure; it
            // never unwrites the file or fails the publication.
            if let Err(error) = ctx.exports.record_success(id, &hash, version) {
                return ExportOutcome::failed(error.to_string());
            }
            // An identical signed copy left the application, exactly as a
            // user-invoked save would have (REQ-PAP-118).
            if let Err(error) = ctx
                .shares
                .record_download(id, version, entry.index, directory)
            {
                return ExportOutcome::failed(error.to_string());
            }
            ExportOutcome::Written {
                file: file.to_string(),
                version,
                created,
            }
        }
        Ok(crate::store::MaintainedWrite::RefusedForeign) => {
            let _ = ctx
                .exports
                .record_failure(id, crate::exports::ExportFailureReason::ForeignFile);
            ExportOutcome::Refused {
                file: file.to_string(),
            }
        }
        Err(crate::store::MaintainedWriteError::Directory(_)) => {
            let _ = ctx
                .exports
                .record_failure(id, crate::exports::ExportFailureReason::FolderUnavailable);
            ExportOutcome::Unavailable {
                file: file.to_string(),
            }
        }
        Err(error) => {
            let _ = ctx
                .exports
                .record_failure(id, crate::exports::ExportFailureReason::WriteFailed);
            ExportOutcome::Failed {
                file: Some(file.to_string()),
                message: error.to_string(),
            }
        }
    }
}

/// Select the exact signed bytes for any delivery channel. An intact matching
/// version is reused; otherwise the current editable state becomes the next
/// immutable publication before delivery (REQ-PAP-045/068, DET-PAP-026/040).
fn publication_for_delivery(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    canonical: &str,
) -> Result<DeliveryPublication, ApiError> {
    let reusable = match ctx.ledger.latest_for(id).map_err(ApiError::Ledger)? {
        Some(entry) if crate::ledger::content_hash(canonical.as_bytes()) == entry.content_hash => {
            match ctx.store.read_published(id, entry.index) {
                Ok(artifact) => {
                    let presented = crate::ledger::proof::verify_presented(artifact.as_bytes());
                    (presented.verdict == crate::ledger::proof::Verdict::Verified
                        && presented.entry.as_ref() == Some(&entry))
                    .then_some((entry, artifact))
                }
                Err(StoreError::NotFound) => None,
                Err(error) => return Err(ApiError::Store(error)),
            }
        }
        _ => None,
    };
    if let Some((entry, artifact)) = reusable {
        // Nothing was frozen, so the maintained file already holds these exact
        // bytes; there is nothing to write.
        return Ok(DeliveryPublication {
            entry,
            artifact,
            published: false,
            export: ExportOutcome::None,
        });
    }
    let publication = freeze_publication(ctx, id, canonical)?;
    Ok(DeliveryPublication {
        entry: publication.entry,
        artifact: publication.artifact,
        published: true,
        export: publication.export,
    })
}

/// DET-PAP-178 / REQ-PAP-198: resolve the one already-frozen artifact selected
/// by a version activity. No working-document read and no publication fallback
/// is permitted here; a missing, mismatched, or damaged artifact is a refusal.
fn exact_publication_for_delivery(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    index: u64,
    requested_version: u64,
) -> Result<DeliveryPublication, ApiError> {
    if ctx.store.read_meta(id)?.immutable {
        let delivery = received_publication_for_delivery(ctx, id)?;
        if delivery.entry.index != index || delivery.entry.display_version() != requested_version {
            return Err(ApiError::BadRequest(
                "selected received version does not match".into(),
            ));
        }
        return Ok(delivery);
    }
    let entry = ctx
        .ledger
        .entry_at(index)
        .map_err(ApiError::Ledger)?
        .filter(|entry| entry.document_id == id)
        .ok_or_else(|| ApiError::BadRequest("the selected publication does not exist".into()))?;
    let version = ctx
        .ledger
        .version_for_entry(&entry)
        .map_err(ApiError::Ledger)?;
    if version != requested_version {
        return Err(ApiError::BadRequest(
            "the selected publication version does not match its index".into(),
        ));
    }
    let artifact = ctx.store.read_published(id, index)?;
    let presented = crate::ledger::proof::verify_presented(artifact.as_bytes());
    if presented.verdict != crate::ledger::proof::Verdict::Verified
        || presented.entry.as_ref() != Some(&entry)
    {
        return Err(ApiError::BadRequest(
            "the selected publication could not be verified".into(),
        ));
    }
    Ok(DeliveryPublication {
        entry,
        artifact,
        published: false,
        export: ExportOutcome::None,
    })
}

/// Freeze one new signed version. Both explicit Publish and Email use this
/// exact sequence so an emailed artifact can never diverge from publication.
fn freeze_publication(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    canonical: &str,
) -> Result<FrozenPublication, ApiError> {
    freeze_publication_guarded(
        ctx,
        id,
        canonical,
        crate::ledger::DocumentVersionExpectation::Any,
    )
}

fn freeze_publication_guarded(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    canonical: &str,
    expectation: crate::ledger::DocumentVersionExpectation,
) -> Result<FrozenPublication, ApiError> {
    // Refuse before recording: a document whose own content carries the proof
    // marker would produce an artifact `strip` rejects forever (fail closed).
    if canonical.contains(crate::ledger::proof::PROOF_OPEN) {
        return Err(ApiError::Proof(
            crate::ledger::proof::ProofError::MarkerInContent,
        ));
    }

    let introduction = ctx.p2p.as_ref().map(|p| p.introduction());
    // REQ-PAP-393 (issue #1488): a handed-over document continues its line.
    let floor = crate::handover::version_floor(&ctx.store.read(id)?.meta.handovers);
    let entry = ctx
        .ledger
        .record_with_peer_after_version_floor(
            &ctx.identity,
            id,
            canonical.as_bytes(),
            crate::store::now_rfc3339(),
            introduction,
            expectation,
            floor,
        )
        .map_err(ApiError::Ledger)?;

    let artifact = crate::ledger::proof::embed(canonical, &entry).map_err(ApiError::Proof)?;

    // If this write fails the entry has already been appended. Leave it: the
    // chain must stay append-only, and the next publish simply takes the next
    // index. A chain with a gap in the artifact store is recoverable; a
    // rewritten chain is not.
    let path = ctx.store.write_published(id, entry.index, &artifact)?;

    // The one place a new publication comes into being, and therefore the one
    // place the maintained folder is brought up to date (DD-071).
    let export = maintain_export(ctx, id, &artifact, &entry);

    Ok(FrozenPublication {
        entry,
        artifact,
        path,
        export,
    })
}

/// GET /api/documents/{id}/verify — **author mode** (REQ-PAP-012, DET-PAP-028).
///
/// Answers three independent questions and never conflates them:
///   * `status`   — does my *current* document still match what I published?
///   * `artifact` — is the frozen file I actually sent still intact on disk?
///   * authority  — does this publication authenticate against the signed head?
///
/// The old single verdict could not tell "I edited my document since publishing"
/// (`mismatch` + `intact`) apart from "the signed file was damaged" (`corrupt`).
/// They are very different problems.
///
/// This is not the check a *recipient* performs — they have no id and no ledger.
/// That is `POST /api/verify` (REQ-PAP-054).
async fn verify_document_route(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let standalone = ctx.store.standalone_html(&id)?;
    // Hash the canonical rendering — the bytes that would ship — not the bare
    // standalone. Hashing the standalone while shipping the bannered copy is
    // precisely the defect of issue #19.
    let canonical = ctx.sources.canonical_with_references(&id, &standalone)?;
    let (entry, version) = match ctx
        .ledger
        .verified_latest_for(&id)
        .map_err(ApiError::Ledger)?
    {
        Some(e) => e,
        None => {
            return Ok(
                Json(json!({ "status": "unrecorded", "artifact": "absent" })).into_response(),
            );
        }
    };

    // REQ-PAP-346: full history audit is explicit; ordinary document opening
    // authenticates only its requested proof under one signed-head snapshot.
    let (status, detail) = match ledger::verify_document(canonical.as_bytes(), &entry) {
        Ok(()) => (
            "verified",
            "this document still matches the version you published".to_string(),
        ),
        Err(e) => ("mismatch", e.to_string()),
    };

    // Independently: is the frozen artifact on disk still the one that was signed?
    let artifact = match ctx.store.read_published(&id, entry.index) {
        Err(StoreError::NotFound) => "absent",
        Err(e) => return Err(ApiError::Store(e)),
        Ok(bytes) => match crate::ledger::proof::verify_presented(bytes.as_bytes()).verdict {
            crate::ledger::proof::Verdict::Verified => "intact",
            _ => "corrupt",
        },
    };

    Ok(Json(json!({
        "status": status,
        "detail": detail,
        "artifact": artifact,
        "author": entry.author,
        "own_node": entry.author == ctx.identity.fingerprint(),
        "index": entry.index,
        "version": version,
        "recorded_at": entry.timestamp,
    }))
    .into_response())
}

/// POST /api/verify — **presented mode** (REQ-PAP-054, DET-PAP-029).
///
/// Takes the raw bytes of a document — no id, no JSON envelope — and verifies it
/// against the signed record carried inside it. Consults no ledger, reads no
/// document, opens no socket. It behaves identically on a node that has never
/// seen the document, which is the only situation a real recipient is ever in.
///
/// Deliberately does **not** consult the local ledger even when it happens to
/// hold an entry for this `document_id`: were it to do so, the endpoint would
/// pass on the author's machine and fail on everyone else's.
///
/// A malformed document is a verification *result*, not a bad request — so this
/// returns 200 with `verdict: "malformed"`, never a 4xx.
async fn verify_presented_route(
    DocumentState(state): DocumentState,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let presented = crate::ledger::proof::verify_presented(&body);
    let mut out = json!({
        "verdict": presented.verdict,
        "detail": presented.detail,
    });
    // Echoed from the record the document carries — claims, not findings.
    if let Some(e) = presented.entry {
        let version = e.display_version();
        out["author"] = json!(e.author);
        out["document_id"] = json!(e.document_id);
        out["index"] = json!(e.index);
        out["version"] = json!(version);
        out["timestamp"] = json!(e.timestamp);
        out["peer"] = json!(e.peer);
        out["proof_schema"] = json!(e.proof_schema());
        out["proof_algorithm"] = json!(e.proof_algorithm());
        out["proof_strength"] = json!(e.proof_strength());
        out["pq_fingerprint"] = json!(e.pq_fingerprint());
        if presented.verdict == crate::ledger::proof::Verdict::Verified {
            out["peer_available"] =
                json!(ctx.p2p.is_some() && crate::p2p::has_valid_introduction(&e));
            let peer = peer_for_author(&ctx, &e.author)?;
            let author = ctx.authors.observe_known(&e, peer.as_ref())?;
            out["author_known"] = json!(author.is_some());
            if let Some(author) = author {
                out["author_label"] = json!(author.label);
                out["author_first_seen"] = json!(author.first_seen);
                out["author_last_seen"] = json!(author.last_seen);
                out["author_verified_count"] = json!(author.verified_count);
                out["author_provenance"] = json!(author.provenance);
            }
        }
    }
    Ok(Json(out).into_response())
}

fn peer_for_author(
    ctx: &crate::identities::IdentityRuntime,
    fingerprint: &str,
) -> Result<Option<crate::p2p::PeerInfo>, ApiError> {
    let Some(p2p) = &ctx.p2p else {
        return Ok(None);
    };
    Ok(p2p
        .store()
        .list_peers()
        .map_err(ApiError::P2p)?
        .into_iter()
        .find(|peer| peer.identity == fingerprint))
}

#[derive(Deserialize)]
struct RememberAuthorQuery {
    label: String,
}

async fn remember_author(
    DocumentState(state): DocumentState,
    Query(query): Query<RememberAuthorQuery>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    // Inspect once only to find a matching peer; AuthorStore::remember repeats
    // verification and never trusts this browser-visible result as consent
    // evidence (DET-PAP-046).
    let presented = crate::ledger::proof::verify_presented(&body);
    let peer = if presented.verdict == crate::ledger::proof::Verdict::Verified {
        peer_for_author(
            &ctx,
            &presented
                .entry
                .as_ref()
                .expect("verified proof has an entry")
                .author,
        )?
    } else {
        None
    };
    let author = ctx.authors.remember(&body, &query.label, peer.as_ref())?;
    Ok(Json(json!(author)).into_response())
}

#[derive(Deserialize)]
struct ImportPeerQuery {
    label: Option<String>,
}

#[derive(Deserialize)]
struct RenamePeerRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    send_suspended: Option<bool>,
}

/// REQ-PAP-143 / DET-PAP-116: add an identity to the blocklist. `label` is an
/// optional device-local name (e.g. the peer's name when blocking from Peers).
#[derive(Deserialize)]
struct BlockIdentityRequest {
    identity: String,
    #[serde(default)]
    label: String,
}

async fn import_peer(
    DocumentState(state): DocumentState,
    Query(query): Query<ImportPeerQuery>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    let presented = crate::ledger::proof::verify_presented(&body);
    if presented.verdict == crate::ledger::proof::Verdict::Verified {
        let entry = presented
            .entry
            .as_ref()
            .expect("verified proof has an entry");
        if let Some(label) = query
            .label
            .as_deref()
            .filter(|label| !label.trim().is_empty())
        {
            ctx.authors.ensure_label_available(&entry.author, label)?;
        }
    }
    let peer = p2p
        .store()
        .import_artifact(&body, query.label.as_deref().unwrap_or(""))
        .map_err(ApiError::P2p)?;
    let entry = crate::ledger::proof::verify_presented(&body)
        .entry
        .expect("peer import accepts only a verified artifact");
    ctx.authors.observe_known(&entry, Some(&peer))?;
    Ok(Json(json!(peer)).into_response())
}

/// REQ-PAP-154 / DET-PAP-136: each saved peer carries backend-computed
/// `outbound`, `inbound`, and `relationship`. People and Send display those
/// fields; they do not recompute them.
fn build_peer_rows(
    peer_store: &crate::p2p::PeerStore,
    consent_store: &crate::consent::ConsentStore,
    share_store: &crate::shares::ShareStore,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let peers = peer_store.list_peers().map_err(ApiError::P2p)?;
    let inbound: std::collections::HashSet<String> = consent_store
        .list_consent()
        .map_err(ApiError::Consent)?
        .into_iter()
        .map(|row| row.identity)
        .collect();
    let used_ours = crate::connection_state::used_invitation_identities(
        consent_store
            .list_invitations()
            .map_err(ApiError::Consent)?
            .into_iter()
            .map(|row| row.state),
    );
    let delivered =
        crate::connection_state::delivered_identities(&share_store.all().map_err(ApiError::P2p)?);
    Ok(peers
        .into_iter()
        .map(|peer| {
            let outbound = crate::connection_state::outbound_state(
                &peer.identity,
                &peer,
                &delivered,
                &used_ours,
            );
            let inbound = inbound.contains(&peer.identity);
            let relationship = crate::connection_state::relationship(outbound, inbound);
            let mut row = serde_json::to_value(&peer).unwrap_or_else(|_| json!({}));
            if let Some(object) = row.as_object_mut() {
                object.insert("outbound".into(), json!(outbound));
                object.insert("inbound".into(), json!(inbound));
                object.insert("relationship".into(), json!(relationship));
            }
            row
        })
        .collect())
}

fn build_shares_peers(
    share_store: &crate::shares::ShareStore,
    doc_store: &crate::store::DocumentStore,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let all_records = share_store.all().map_err(ApiError::P2p)?;
    let mut titles: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    for record in &all_records {
        if record.peer.is_none() || titles.contains_key(&record.document) {
            continue;
        }
        let title = match doc_store.read_meta(&record.document) {
            Ok(meta) => Some(meta.title),
            Err(StoreError::NotFound) => None,
            Err(error) => return Err(ApiError::Store(error)),
        };
        titles.insert(record.document.clone(), title);
    }
    let mut by_peer: std::collections::BTreeMap<&str, Vec<&crate::shares::ShareRecord>> =
        std::collections::BTreeMap::new();
    let mut peer_order: Vec<&str> = Vec::new();
    for record in &all_records {
        let Some(peer) = record.peer.as_deref() else {
            continue;
        };
        if !titles.get(&record.document).is_some_and(Option::is_some) {
            continue;
        }
        by_peer.entry(peer).or_default().push(record);
        peer_order.retain(|id| *id != peer);
        peer_order.push(peer);
    }
    Ok(peer_order
        .iter()
        .rev()
        .map(|identity| {
            let deliveries = &by_peer[identity];
            json!({
                "identity": identity,
                "count": deliveries.len(),
                "deliveries": deliveries.iter().map(|record| json!({
                    "document": record.document,
                    "title": titles[&record.document],
                    "version": record.version,
                    "at": record.at,
                })).collect::<Vec<_>>(),
            })
        })
        .collect())
}

fn update_peer_in_stores(
    peer_store: &crate::p2p::PeerStore,
    authors: &crate::authors::AuthorStore,
    identity: &str,
    request: &RenamePeerRequest,
) -> Result<crate::p2p::PeerInfo, ApiError> {
    let previous = peer_store.peer(identity).map_err(ApiError::P2p)?;
    if request.label.is_none() && request.send_suspended.is_none() {
        return Err(ApiError::BadRequest(
            "peer update requires a label or send-suspended change".into(),
        ));
    }
    if let Some(label) = request.label.as_deref() {
        authors.ensure_label_available(identity, label)?;
    }
    let peer = if let Some(suspended) = request.send_suspended {
        peer_store
            .set_send_suspended(identity, suspended)
            .map_err(ApiError::P2p)?
    } else {
        previous.clone()
    };
    let peer = if let Some(label) = request.label.as_deref() {
        peer_store
            .rename_peer(identity, label)
            .map_err(ApiError::P2p)?
    } else {
        peer
    };
    if let Some(label) = request.label.as_deref() {
        if let Err(error) = authors.sync_peer_label(identity, label) {
            let _ = peer_store.rename_peer(identity, &previous.label);
            return Err(ApiError::Author(error));
        }
    }
    Ok(peer)
}

async fn list_peers(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    let rows = build_peer_rows(p2p.store(), p2p.consent(), &ctx.shares)?;
    Ok(Json(json!(rows)).into_response())
}

async fn rename_peer(
    DocumentState(state): DocumentState,
    Path(identity): Path<String>,
    Json(request): Json<RenamePeerRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    let peer = update_peer_in_stores(p2p.store(), &ctx.authors, &identity, &request)?;
    Ok(Json(json!(peer)).into_response())
}

async fn forget_peer(
    DocumentState(state): DocumentState,
    Path(identity): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    crate::consent::forget_person(p2p.store(), p2p.consent(), &identity)
        .map_err(ApiError::Consent)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_inbox(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    Ok(Json(json!(p2p.store().list_inbox().map_err(ApiError::P2p)?)).into_response())
}

/// REQ-PAP-143 / DET-PAP-116: the blocklist management routes.
async fn list_blocklist(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    Ok(Json(json!(p2p.store().list_blocked().map_err(ApiError::P2p)?)).into_response())
}

async fn block_identity(
    DocumentState(state): DocumentState,
    Json(request): Json<BlockIdentityRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    // Adding a saved peer to the blocklist detaches it from the registry
    // (handled inside `block`), so a blocked identity is never a send target.
    let blocked = crate::consent::block_identity(
        p2p.store(),
        p2p.consent(),
        &request.identity,
        &request.label,
    )
    .map_err(ApiError::Consent)?;
    revoke_lent_keys_matching(&state, None, Some(&request.identity)).await;
    Ok(Json(json!(blocked)).into_response())
}

async fn unblock_identity(
    DocumentState(state): DocumentState,
    Path(identity): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    crate::consent::unblock_identity(p2p.store(), &identity).map_err(ApiError::Consent)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// REQ-PAP-138 / DET-PAP-111: the inbox grouped by document, latest version
/// forward. Additive — the flat `list_inbox` above is unchanged.
async fn list_inbox_grouped(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    Ok(Json(json!(p2p
        .store()
        .list_inbox_grouped()
        .map_err(ApiError::P2p)?))
    .into_response())
}

async fn read_inbox(
    DocumentState(state): DocumentState,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    let bytes = p2p.store().read_inbox(&name).map_err(ApiError::P2p)?;
    // DET-PAP-008 / issue #364. These are peer-authored bytes: the proof says who
    // sent them, not that their HTML is safe to run. So the server never claims
    // they are a page — a navigation downloads them, and a browser that ignored
    // the disposition would still render them script-free. The bearer nest is
    // the boundary; this is defence in depth, like `read_managed_source`. Any
    // interactive view stays the UI's sandboxed `srcdoc`.
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "sandbox"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response())
}

async fn reject_inbox_document(
    DocumentState(state): DocumentState,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    p2p.store().remove_inbox(&name).map_err(ApiError::P2p)?;
    Ok(Json(json!({ "rejected": true, "name": name })).into_response())
}

async fn import_inbox_document(
    DocumentState(state): DocumentState,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    let inbox_entry = p2p
        .store()
        .list_inbox()
        .map_err(ApiError::P2p)?
        .into_iter()
        .find(|item| item.name == name);
    let artifact = p2p.store().read_inbox(&name).map_err(ApiError::P2p)?;
    let design = state.designs.default_design();
    let css = state.designs.css(design)?;
    let imported = if let Some(summary) = inbox_entry.as_ref().and_then(|item| item.drop_return.as_ref()) {
        if let Some(target_id) = summary.target_document_id.as_deref() {
            ctx.store.read_meta(target_id)?
        } else {
            let html_str = std::str::from_utf8(&artifact)
                .map_err(|_| ApiError::BadRequest("returned drop artifact is not UTF-8".into()))?;
            let body_html = crate::document_store::render::extract_body(html_str).unwrap_or(html_str);
            let title = inbox_entry
                .as_ref()
                .map(|item| item.title.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("Returned document");
            let meta = ctx.store.create(title, design, css)?;
            ctx.store
                .update(&meta.id, Some(title), Some(body_html), css, None)?
        }
    } else {
        ctx.store.import_received(&artifact, design, css)?
    };
    ctx.document_search.schedule_upsert(imported.id.clone());
    p2p.store().remove_inbox(&name).map_err(ApiError::P2p)?;
    Ok(Json(imported).into_response())
}

#[derive(Deserialize)]
struct SendPeerRequest {
    peer: String,
    publication_index: Option<u64>,
    version: Option<u64>,
}

async fn send_document_to_peer(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(request): Json<SendPeerRequest>,
) -> Result<Response, ApiError> {
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.sensitive_identity().await?;
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    let delivery = match (request.publication_index, request.version) {
        (Some(index), Some(version)) => exact_publication_for_delivery(&ctx, &id, index, version)?,
        (None, None) => current_publication_for_delivery(&state, &ctx, &id)?,
        _ => {
            return Err(ApiError::BadRequest(
                "publication_index and version must be supplied together".into(),
            ))
        }
    };
    let DeliveryPublication {
        entry,
        artifact,
        published,
        export,
    } = delivery;
    let version = delivery_version(&ctx, &entry)?;
    let received = p2p
        .send(&request.peer, artifact.as_bytes())
        .await
        .map_err(ApiError::P2p)?;
    // REQ-PAP-118: record only after the receiver's positive acknowledgement.
    // A failed record never retracts the delivery that already happened.
    let recording_error = ctx
        .shares
        .record_peer(&id, version, entry.index, &request.peer)
        .err()
        .map(|error| error.to_string());
    let mut response = json!({"delivered": true, "peer": request.peer, "bytes": artifact.len(), "receipt": received, "published": published, "index": entry.index, "version": version, "recorded": recording_error.is_none(), "export": export.to_json()});
    if let Some(error) = recording_error {
        response["recording_error"] = json!(error);
    }
    Ok(Json(response).into_response())
}

/// REQ-PAP-119 / DET-PAP-091: the open document's outbound share history —
/// each receiving peer's latest version plus every channel entry, newest
/// first, with the latest published version for the staleness comparison.
async fn document_shares(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?; // an unknown document id is an explicit error
    let records = ctx.shares.for_document(&id).map_err(ApiError::P2p)?;
    let current_version = match ctx.ledger.latest_for(&id).map_err(ApiError::Ledger)? {
        Some(entry) => Some(
            ctx.ledger
                .version_for_entry(&entry)
                .map_err(ApiError::Ledger)?,
        ),
        None => None,
    };
    // Append order means the last record per fingerprint is the latest.
    let mut latest = std::collections::BTreeMap::new();
    for record in &records {
        if let Some(peer) = &record.peer {
            latest.insert(peer.clone(), (record.version, record.at.clone()));
        }
    }
    let peers: Vec<serde_json::Value> = latest
        .into_iter()
        .map(
            |(identity, (version, at))| json!({"identity": identity, "version": version, "at": at}),
        )
        .collect();
    let deliveries: Vec<crate::shares::ShareRecord> = records.into_iter().rev().collect();
    Ok(
        Json(json!({"current_version": current_version, "peers": peers, "deliveries": deliveries}))
            .into_response(),
    )
}

/// REQ-PAP-119 / DET-PAP-091: the active identity's complete share history,
/// grouped both ways for the Shared tab — by document and by peer, most
/// recent activity first. Permanently deleted documents stay listed, flagged
/// rather than dropped; any other store failure propagates instead of
/// masquerading as deletion.
async fn shares_overview(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let all_records = ctx.shares.all().map_err(ApiError::P2p)?;

    // A record whose document no longer exists is omitted everywhere: the
    // history of a permanently deleted document is purged with it, and an
    // orphan left by a failed purge must not resurface as an unnameable row.
    let mut titles: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    let mut current_versions: std::collections::BTreeMap<String, Option<u64>> =
        std::collections::BTreeMap::new();
    let mut archived_flags: std::collections::BTreeMap<String, bool> =
        std::collections::BTreeMap::new();
    for record in &all_records {
        if titles.contains_key(&record.document) {
            continue;
        }
        let title = match ctx.store.read(&record.document) {
            Ok(document) => {
                archived_flags.insert(record.document.clone(), document.meta.archived);
                Some(document.meta.title)
            }
            Err(StoreError::NotFound) => None,
            Err(error) => return Err(ApiError::Store(error)),
        };
        titles.insert(record.document.clone(), title);
        let current = match ctx
            .ledger
            .latest_for(&record.document)
            .map_err(ApiError::Ledger)?
        {
            Some(entry) => Some(
                ctx.ledger
                    .version_for_entry(&entry)
                    .map_err(ApiError::Ledger)?,
            ),
            None => None,
        };
        current_versions.insert(record.document.clone(), current);
    }
    let records: Vec<&crate::shares::ShareRecord> = all_records
        .iter()
        .filter(|record| titles[&record.document].is_some())
        .collect();

    // Group both ways. Group headers are ordered by latest activity (the
    // most recently active document/peer first); the events inside each group
    // stay in true chronological order — the file's append order.
    let mut by_document: std::collections::BTreeMap<&str, Vec<&crate::shares::ShareRecord>> =
        std::collections::BTreeMap::new();
    let mut document_order: Vec<&str> = Vec::new();
    let mut by_peer: std::collections::BTreeMap<&str, Vec<&crate::shares::ShareRecord>> =
        std::collections::BTreeMap::new();
    let mut peer_order: Vec<&str> = Vec::new();

    for record in records {
        by_document
            .entry(record.document.as_str())
            .or_default()
            .push(record);
        document_order.retain(|id| *id != record.document.as_str());
        document_order.push(record.document.as_str());
        if let Some(peer) = &record.peer {
            by_peer.entry(peer).or_default().push(record);
            peer_order.retain(|id| *id != peer.as_str());
            peer_order.push(peer);
        }
    }

    let documents: Vec<serde_json::Value> = document_order
        .iter()
        .rev()
        .map(|id| {
            let deliveries = &by_document[id];
            json!({
                "document": id,
                "title": titles[*id],
                "current_version": current_versions[*id],
                "archived": archived_flags.get(*id).copied().unwrap_or(false),
                "count": deliveries.len(),
                "deliveries": deliveries,
            })
        })
        .collect();
    let peers: Vec<serde_json::Value> = peer_order
        .iter()
        .rev()
        .map(|identity| {
            let deliveries = &by_peer[identity];
            json!({
                "identity": identity,
                "count": deliveries.len(),
                "deliveries": deliveries.iter().map(|record| json!({
                    "document": record.document,
                    "title": titles[&record.document],
                    "version": record.version,
                    "at": record.at,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({"documents": documents, "peers": peers})).into_response())
}

/// REQ-PAP-119 / DET-PAP-091: everything delivered to one saved peer, newest
/// first. Records of permanently deleted documents are purged with the
/// document and never listed — a record without its document cannot say what
/// was shared; any other store failure propagates instead of masquerading as
/// deletion.
async fn peer_shares(
    DocumentState(state): DocumentState,
    Path(identity): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let p2p = ctx
        .p2p
        .as_ref()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))?;
    p2p.store().peer(&identity).map_err(ApiError::P2p)?; // unknown peer is explicit
    let records = ctx.shares.for_peer(&identity).map_err(ApiError::P2p)?;
    let mut titles: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    let mut deliveries = Vec::new();
    for record in records.into_iter().rev() {
        let title = match titles.get(&record.document) {
            Some(known) => known.clone(),
            None => {
                let resolved = match ctx.store.read(&record.document) {
                    Ok(document) => Some(document.meta.title),
                    Err(StoreError::NotFound) => None,
                    Err(error) => return Err(ApiError::Store(error)),
                };
                titles.insert(record.document.clone(), resolved.clone());
                resolved
            }
        };
        let Some(title) = title else { continue }; // orphan of a failed purge
        deliveries.push(json!({
            "document": record.document,
            "title": title,
            "version": record.version,
            "index": record.index,
            "at": record.at,
            "channel": record.channel,
        }));
    }
    Ok(Json(json!({"deliveries": deliveries})).into_response())
}

#[derive(Debug, Deserialize)]
struct CreateReviewCommentRequest {
    /// DET-PAP-139: the passage's durable anchor, read from the document by the
    /// canvas helper. The superseded shape carried a positional selector and
    /// the element's serialized markup, both recomputed from a live DOM.
    anchor: String,
    #[serde(default)]
    target_text: String,
    context: String,
    text: String,
    /// Issue #1010: the client's save id; a repeat returns the stored comment.
    #[serde(default, rename = "requestId")]
    request_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateReviewCommentRequest {
    text: String,
}

/// REQ-PAP-078 / DET-PAP-048: private review overlay CRUD is available only
/// for immutable received packages and never mutates their signed bytes.
async fn list_document_reviews(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    let source = source_from_meta(&document.meta)?;
    Ok(Json(ctx.reviews.list_local(&source)?).into_response())
}

async fn create_document_review(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(request): Json<CreateReviewCommentRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    let source = source_from_meta(&document.meta)?;
    let (comment, created) = ctx.reviews.create_local_once(
        &id,
        source,
        &request.anchor,
        &request.target_text,
        &request.context,
        &request.text,
        request.request_id.as_deref(),
    )?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((status, Json(comment)).into_response())
}

async fn update_document_review(
    DocumentState(state): DocumentState,
    Path((id, comment_id)): Path<(String, String)>,
    Json(request): Json<UpdateReviewCommentRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    let source = source_from_meta(&document.meta)?;
    Ok(Json(
        ctx.reviews
            .update_local_text(&source, &comment_id, &request.text)?,
    )
    .into_response())
}

async fn delete_document_review(
    DocumentState(state): DocumentState,
    Path((id, comment_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    let source = source_from_meta(&document.meta)?;
    let comment = ctx.reviews.delete_local(&source, &comment_id)?;
    Ok(Json(json!({"deleted": true, "comment": comment})).into_response())
}

async fn share_document_reviews(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.sensitive_identity().await?;
    let document = ctx.store.read(&id)?;
    let source = source_from_meta(&document.meta)?;
    let selected = ctx.reviews.claim_all_for_sending(&source)?;
    let selected_ids = selected
        .iter()
        .map(|comment| comment.id.clone())
        .collect::<Vec<_>>();

    let result: Result<String, ApiError> = async {
        let p2p = ctx
            .p2p
            .as_ref()
            .ok_or_else(|| ApiError::BadRequest("direct review delivery is unavailable".into()))?;
        let source_html = document.source_html.as_deref().ok_or_else(|| {
            ApiError::BadRequest("received document has no exact signed source".into())
        })?;
        // A verified dropped document may not yet have populated the peer
        // registry. Its signed introduction is sufficient to learn the exact
        // fingerprint-addressed endpoint immediately before review delivery.
        p2p.store()
            .import_artifact(source_html.as_bytes(), "")
            .map_err(ApiError::P2p)?;
        let payload = new_envelope_payload(
            source.clone(),
            source.author.clone(),
            ctx.identity.fingerprint(),
            p2p.endpoint_id(),
            &selected,
        )?;
        let envelope = SignedReviewEnvelope::sign(payload, &ctx.identity)?;
        let encoded = envelope.encode()?;
        let acknowledged = p2p
            .send_review(&source.author, &encoded)
            .await
            .map_err(ApiError::P2p)?;
        if acknowledged != envelope.payload.envelope_id {
            return Err(ApiError::BadRequest(
                "peer acknowledged a different review envelope".into(),
            ));
        }
        Ok(acknowledged)
    }
    .await;

    match result {
        Ok(envelope_id) => {
            let comments = ctx.reviews.set_state(
                &source,
                &selected_ids,
                ReviewDeliveryState::Delivered,
                Some(&envelope_id),
            )?;
            Ok(Json(json!({
                "delivered": true,
                "envelope_id": envelope_id,
                "comments": comments,
            }))
            .into_response())
        }
        Err(error) => {
            // Preserve the selected text/targets and make an honest retry state
            // before returning the delivery error to the browser.
            ctx.reviews
                .set_state(&source, &selected_ids, ReviewDeliveryState::Failed, None)?;
            Err(error)
        }
    }
}

async fn list_received_reviews(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let _action_guard = ctx.reviews.action_guard()?;
    recover_review_journal_guarded(ctx.as_ref())?;
    let unresolved_count = ctx.reviews.unresolved_count()?;
    let mut rows = Vec::new();
    for review in ctx.reviews.list_received()? {
        let envelope_id = review.envelope.payload.envelope_id.clone();
        let mut row = json!(review);
        if let Some(object) = row.as_object_mut() {
            object.insert(
                "decisions".into(),
                json!(ctx.reviews.decisions_for(&envelope_id)?),
            );
            object.insert("unresolved_count".into(), json!(unresolved_count));
        }
        rows.push(row);
    }
    Ok(Json(rows).into_response())
}

async fn read_received_review(
    DocumentState(state): DocumentState,
    Path(envelope_id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let _action_guard = ctx.reviews.action_guard()?;
    recover_review_journal_guarded(ctx.as_ref())?;
    let review = ctx.reviews.received(&envelope_id)?;
    let source_html = ctx
        .reviews
        .exact_source_html(&review.envelope.payload.source)?;
    let current_document = match ctx.store.read(&review.envelope.payload.source.document_id) {
        Ok(document) if !document.meta.immutable => Some(document),
        Ok(_) | Err(StoreError::NotFound) => None,
        Err(error) => return Err(ApiError::Store(error)),
    };
    let decisions = ctx.reviews.decisions_for(&envelope_id)?;
    let unresolved_count = ctx.reviews.unresolved_count()?;
    Ok(Json(json!({
        "review": review,
        "source_html": source_html,
        "current_document": current_document,
        "decisions": decisions,
        "unresolved_count": unresolved_count,
    }))
    .into_response())
}

async fn reject_received_review(
    DocumentState(state): DocumentState,
    Path(envelope_id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let rejected = ctx.reviews.reject_received(&envelope_id)?;
    Ok(Json(json!({
        "rejected": true,
        "envelope_id": rejected.envelope.payload.envelope_id,
    }))
    .into_response())
}

#[derive(Deserialize)]
struct ReceivedDecisionRequest {
    decision: String,
}

async fn set_received_review_decision(
    DocumentState(state): DocumentState,
    Path((envelope_id, comment_id)): Path<(String, String)>,
    Json(request): Json<ReceivedDecisionRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let _action_guard = ctx.reviews.action_guard()?;
    recover_review_journal_guarded(ctx.as_ref())?;
    let scope = ReviewActionScope {
        envelope_id,
        comment_id,
    };
    let decision = match request.decision.as_str() {
        "acknowledged" => Some(ReceivedCommentDecisionState::Acknowledged),
        "unresolved" => None,
        "addressed" => {
            return Err(ApiError::BadRequest(
                "addressed is produced only by a completed document action".into(),
            ))
        }
        _ => return Err(ApiError::BadRequest("unknown review decision".into())),
    };
    ctx.reviews.set_user_decision_guarded(&scope, decision)?;
    Ok(Json(json!({
        "decisions": ctx.reviews.decisions_for(&scope.envelope_id)?,
        "unresolved_count": ctx.reviews.unresolved_count()?,
    }))
    .into_response())
}

fn recover_review_journal_guarded(
    ctx: &crate::identities::IdentityRuntime,
) -> Result<(), ApiError> {
    let Some(journal) = ctx.reviews.journal()? else {
        return Ok(());
    };
    let document = ctx.store.read(&journal.source_document_id)?;
    let at_before =
        document.body_html == journal.before_body && document.meta.design == journal.before_design;
    let at_after =
        document.body_html == journal.after_body && document.meta.design == journal.after_design;
    if at_after {
        ctx.reviews.mark_addressed_guarded(&journal.scope)?;
        ctx.reviews.clear_journal()?;
        return Ok(());
    }
    if at_before {
        ctx.reviews.clear_journal()?;
        return Ok(());
    }
    Err(ApiError::Review(ReviewError::Invalid(
        "review action recovery found an ambiguous document state; the comment remains unresolved"
            .into(),
    )))
}

async fn apply_received_review_proposal(
    DocumentState(state): DocumentState,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let _action_guard = ctx.reviews.action_guard()?;
    recover_review_journal_guarded(ctx.as_ref())?;
    let proposal = ctx.reviews.proposal(&token)?;
    let expected = required_expectation(&headers, &ctx.store, &proposal.source_document_id)?;
    if expected.encode() != proposal.before_token {
        return Err(ApiError::Store(StoreError::VersionMismatch {
            current: Box::new(ctx.store.version_token(&proposal.source_document_id)?),
        }));
    }
    let document = ctx.store.read(&proposal.source_document_id)?;
    let affected = ctx.reviews.affected_unresolved(
        &proposal.source_document_id,
        &proposal.scope,
        &document.body_html,
        &proposal.proposed_body,
    )?;
    let expected_ids = proposal
        .affected
        .iter()
        .map(|item| (&item.envelope_id, &item.comment_id))
        .collect::<Vec<_>>();
    let actual_ids = affected
        .iter()
        .map(|item| (&item.envelope_id, &item.comment_id))
        .collect::<Vec<_>>();
    if expected_ids != actual_ids {
        return Err(ApiError::BadRequest(
            "the review conflict changed; revise the edit from the current document".into(),
        ));
    }
    let after_body = review_after_body(&document.body_html, &proposal.proposed_body);
    let after_design = proposal
        .proposed_design
        .as_deref()
        .unwrap_or(&document.meta.design)
        .to_string();
    ctx.reviews.begin_journal(&ReviewActionJournal {
        source_document_id: document.meta.id.clone(),
        scope: proposal.scope.clone(),
        before_body: document.body_html.clone(),
        before_design: document.meta.design.clone(),
        after_body,
        after_design,
    })?;
    let persisted = ctx.store.update_from_turn_with_kind(
        &document.meta.id,
        &document.body_html,
        &proposal.proposed_body,
        (
            proposal.proposed_design.as_deref(),
            crate::store::HistoryKind::Review,
        ),
        &expected,
        |design| {
            state
                .designs
                .css(design)
                .map(str::to_owned)
                .map_err(|error| StoreError::Corrupt(error.to_string()))
        },
    );
    let meta = match persisted {
        Ok(meta) => meta,
        Err(error) => {
            let _ = ctx.reviews.clear_journal();
            return Err(ApiError::Store(error));
        }
    };
    ctx.document_search
        .schedule_upsert(document.meta.id.clone());
    ctx.reviews.mark_addressed_guarded(&proposal.scope)?;
    ctx.reviews.clear_journal()?;
    ctx.reviews.remove_proposal(&token)?;
    let response = Json(json!({
        "meta": meta,
        "decisions": ctx.reviews.decisions_for(&proposal.scope.envelope_id)?,
        "unresolved_count": ctx.reviews.unresolved_count()?,
        "affected": affected,
    }))
    .into_response();
    Ok(with_etag(
        response,
        &ctx.store.version_token(&proposal.source_document_id)?,
    ))
}

/// DET-PAP-048: begin feedback work from the exact signed version the reviewer
/// saw, never from the source document's potentially newer working body.
async fn clone_received_review_source(
    DocumentState(state): DocumentState,
    Path(envelope_id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let review = ctx.reviews.received(&envelope_id)?;
    let source_html = ctx
        .reviews
        .exact_source_html(&review.envelope.payload.source)?;
    let design = state.designs.default_design();
    let css = state.designs.css(design)?;
    let immutable = ctx
        .store
        .import_received(source_html.as_bytes(), design, css)?;
    let clone = ctx.store.clone_document(&immutable.id, css)?;
    ctx.document_search.schedule_upsert(immutable.id.clone());
    ctx.document_search.schedule_upsert(clone.id.clone());
    Ok((StatusCode::CREATED, Json(clone)).into_response())
}
