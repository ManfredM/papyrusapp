//! Local-source HTTP translation and route composition (issue #418).
use crate::http::document_scope::DocumentState;

use axum::{
    body::Body,
    extract::{Path, Query},
    http::{header, StatusCode},
    response::Response,
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

use crate::api::{ApiError, AppState};
use crate::local_sources::{
    FolderSelectionDecision, FolderSelectionPrompt, SourceError, SourceSelectionPrompt,
    SymlinkConsentDecision,
};
use crate::native_paths::{choose_chat_sources, choose_directory, reveal_in_finder};
use crate::store::StoreError;

#[derive(Deserialize)]
struct SymlinkConsentRequest {
    decision: SymlinkConsentDecision,
}

#[derive(Deserialize)]
struct FolderSelectionRequest {
    decision: FolderSelectionDecision,
}

#[derive(Deserialize)]
struct ManagedSourceQuery {
    name: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default = "managed_file_kind")]
    kind: String,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    ordinal: Option<u32>,
}

fn managed_file_kind() -> String {
    "file".into()
}

async fn list_chat_sources(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    Ok(Json(ctx.sources.list_labelled(&id)?))
}

#[derive(Deserialize)]
struct ReferenceRequest {
    document: String,
}

#[derive(Deserialize)]
struct ContextStateRequest {
    in_context: bool,
}

fn publish_document_sources_updated(state: &AppState, fingerprint: &str, document_id: &str) {
    if state.conversation_identity.is_none() {
        state.identities.publish_document_event(
            fingerprint,
            "local",
            document_id,
            crate::document_events::DocumentEventKind::ConversationUpdated,
            None,
            None,
        );
    }
}

async fn set_chat_source_context(
    DocumentState(state): DocumentState,
    Path((id, source_id)): Path<(String, String)>,
    Json(request): Json<ContextStateRequest>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    let sources = ctx
        .sources
        .set_context(&id, &source_id, request.in_context)?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(sources))
}

/// REQ-PAP-153 / DET-PAP-135: attach another of this identity's documents to a
/// chat. The runtime hands out the document owner's stores and only those, so
/// the reference cannot name a document of any other identity.
async fn reference_chat_source(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(request): Json<ReferenceRequest>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources.reference_document(&id, &request.document)?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(ctx.sources.list_labelled(&id)?))
}

#[derive(Deserialize)]
struct LibraryFolderRequest {
    folder: String,
}

/// Issue #1434 / REQ-PAP-153: attach a folder of this identity's library.
async fn reference_library_folder(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(request): Json<LibraryFolderRequest>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources.reference_library_folder(&id, &request.folder)?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(ctx.sources.list_labelled(&id)?))
}

/// Issue #1424 / REQ-PAP-083: the chat chooser takes folders and files,
/// several at once, and returns only a pending selection to confirm.
async fn choose_chat_source(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<SourceSelectionPrompt>, ApiError> {
    let ctx = state.identity_runtime();
    let items = tokio::task::spawn_blocking(choose_chat_sources)
        .await
        .map_err(|error| SourceError::Picker(format!("folder chooser stopped: {error}")))??
        // The browser already treats this exact text as a quiet cancellation.
        .ok_or_else(|| SourceError::Picker("folder selection was cancelled".into()))?;
    Ok(Json(ctx.sources.begin_source_selection(
        &id,
        &items,
        state.search.as_ref(),
    )?))
}

async fn decide_folder_selection(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<FolderSelectionRequest>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    let sources = ctx
        .sources
        .decide_folder_selection(&id, &request_id, request.decision)?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(sources))
}

async fn remove_chat_source(
    DocumentState(state): DocumentState,
    Path((id, source_id)): Path<(String, String)>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources.remove(&id, &source_id)?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(ctx.sources.list_labelled(&id)?))
}

// REQ-PAP-338 / DET-PAP-333: native selection never accepts a browser path.
async fn replace_chat_source_folder(
    DocumentState(state): DocumentState,
    Path((id, source_id)): Path<(String, String)>,
) -> Result<Json<FolderSelectionPrompt>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources.missing_folder_path(&id, &source_id)?;
    let directory = tokio::task::spawn_blocking(choose_directory)
        .await
        .map_err(|e| SourceError::Picker(format!("folder chooser stopped: {e}")))??;
    Ok(Json(ctx.sources.begin_folder_replacement(
        &id,
        &source_id,
        &directory,
        state.search.as_ref(),
    )?))
}

async fn reveal_chat_source(
    DocumentState(state): DocumentState,
    Path((id, source_id)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let path = ctx.sources.reveal_folder_path(&id, &source_id)?;
    tokio::task::spawn_blocking(move || reveal_in_finder(&path))
        .await
        .map_err(|error| SourceError::Picker(format!("Finder reveal stopped: {error}")))??;
    Ok(Json(json!({ "ok": true })))
}

async fn clear_chat_sources(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources.clear(&id)?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(ctx.sources.list_labelled(&id)?))
}

/// REQ-PAP-086/093: the request body is copied into document-owned storage;
/// the external path never crosses the browser/server boundary.
async fn ingest_managed_source(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Query(query): Query<ManagedSourceQuery>,
    body: Body,
) -> Result<Json<crate::local_sources::ChatSources>, ApiError> {
    let ctx = state.identity_runtime();
    if state.conversation_identity.is_none() {
        let document = ctx.store.read(&id)?;
        if document.meta.immutable {
            return Err(ApiError::Store(StoreError::Immutable(id)));
        }
    }
    let mime_type = query
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let ingestion_key = match (query.request_id.as_deref(), query.ordinal) {
        (Some(request_id), Some(ordinal)) if crate::store::valid_id(request_id) => {
            Some(format!("{request_id}:{ordinal}"))
        }
        (None, None) => None,
        _ => {
            return Err(ApiError::BadRequest(
                "attachment request id and ordinal are invalid".into(),
            ));
        }
    };
    if query.kind == "image" {
        let mime_type = mime_type
            .ok_or_else(|| ApiError::BadRequest("pasted image is missing its media type".into()))?;
        if !mime_type.starts_with("image/") {
            return Err(ApiError::BadRequest(
                "clipboard attachment is not an image".into(),
            ));
        }
        // REQ-PAP-093 (DD-112): attachment is model-independent — the gate is
        // whether Papyrus can embed or convert the picture, not whether the
        // selected model could receive it. Reading and transmission keep
        // their own capability gates.
        let embeddable = matches!(
            mime_type,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/tiff"
        );
        if !embeddable {
            return Err(ApiError::BadRequest(format!(
                "Papyrus cannot use {mime_type} images in a document"
            )));
        }
    } else if query.kind != "file" {
        return Err(ApiError::BadRequest(
            "managed source kind must be file or image".into(),
        ));
    }
    ctx.sources
        .ingest_managed_body(
            &id,
            &query.name,
            mime_type,
            &query.kind,
            ingestion_key.as_deref(),
            body,
        )
        .await?;
    publish_document_sources_updated(&state, &ctx.fingerprint, &id);
    Ok(Json(ctx.sources.list_labelled(&id)?))
}

async fn read_managed_source(
    DocumentState(state): DocumentState,
    Path((id, source_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let (source, bytes) = ctx.sources.managed_content_for_user(&id, &source_id)?;
    let mime_type = source
        .mime_type
        .unwrap_or_else(|| "application/octet-stream".into());
    // DET-PAP-008 / #126 item 2. Defence in depth, deliberately — the boundary
    // is that this route lives inside the bearer nest and `require_token`
    // accepts the token only as a header (src/security.rs), so a top-level
    // navigation cannot reach it and the stored media type never meets a
    // renderer. These two headers exist so a later change — a query-token
    // fallback, an attachment opened in a tab — cannot quietly turn stored
    // bytes into a document in the app's own origin. Neither affects a
    // `fetch`, so the editor's thumbnail is untouched.
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime_type)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_DISPOSITION, "attachment")
        .body(Body::from(bytes))
        .map_err(|error| ApiError::BadRequest(format!("cannot return attachment: {error}")))
}

async fn list_source_access(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<Vec<crate::local_sources::SourceAccessDisclosure>>, ApiError> {
    let ctx = state.identity_runtime();
    Ok(Json(ctx.sources.disclosures(&id)?))
}

async fn decide_symlink_consent(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<SymlinkConsentRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources
        .decide_symlink_consent(&id, &request_id, request.decision)?;
    Ok(Json(json!({ "ok": true })))
}

pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new()
        .merge(super::reference_graph::authenticated_router())
        .route(
            "/design-workspaces/{workspace_id}/sources",
            get(list_chat_sources).delete(clear_chat_sources),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/choose",
            post(choose_chat_source),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/references",
            post(reference_chat_source),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/library-folders",
            post(reference_library_folder),
        )
        .route(
            "/design-workspaces/{workspace_id}/source-choices/{request_id}",
            post(decide_folder_selection),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/{source_id}",
            axum::routing::delete(remove_chat_source),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/{source_id}/context",
            put(set_chat_source_context),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/{source_id}/reveal",
            post(reveal_chat_source),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/files",
            post(ingest_managed_source),
        )
        .route(
            "/design-workspaces/{workspace_id}/sources/{source_id}/content",
            get(read_managed_source),
        )
        .route(
            "/design-workspaces/{workspace_id}/source-access",
            get(list_source_access),
        )
        .route(
            "/design-workspaces/{workspace_id}/source-consents/{request_id}",
            post(decide_symlink_consent),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources",
            get(list_chat_sources).delete(clear_chat_sources),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/choose",
            post(choose_chat_source),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/references",
            post(reference_chat_source),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/library-folders",
            post(reference_library_folder),
        )
        .route(
            "/library/workspaces/{workspace_id}/source-choices/{request_id}",
            post(decide_folder_selection),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/{source_id}",
            axum::routing::delete(remove_chat_source),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/{source_id}/context",
            put(set_chat_source_context),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/{source_id}/reveal",
            post(reveal_chat_source),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/files",
            post(ingest_managed_source),
        )
        .route(
            "/library/workspaces/{workspace_id}/sources/{source_id}/content",
            get(read_managed_source),
        )
        .route(
            "/library/workspaces/{workspace_id}/source-access",
            get(list_source_access),
        )
        .route(
            "/library/workspaces/{workspace_id}/source-consents/{request_id}",
            post(decide_symlink_consent),
        )
        .route(
            "/documents/{id}/sources",
            get(list_chat_sources).delete(clear_chat_sources),
        )
        .route("/documents/{id}/sources/choose", post(choose_chat_source))
        .route(
            "/documents/{id}/sources/{source_id}/replace-folder",
            post(replace_chat_source_folder),
        )
        .route(
            "/documents/{id}/sources/references",
            post(reference_chat_source),
        )
        .route(
            "/documents/{id}/sources/library-folders",
            post(reference_library_folder),
        )
        .route(
            "/documents/{id}/source-choices/{request_id}",
            post(decide_folder_selection),
        )
        .route(
            "/documents/{id}/sources/{source_id}",
            axum::routing::delete(remove_chat_source),
        )
        .route(
            "/documents/{id}/sources/{source_id}/context",
            put(set_chat_source_context),
        )
        .route(
            "/documents/{id}/sources/{source_id}/reveal",
            post(reveal_chat_source),
        )
        .route("/documents/{id}/sources/files", post(ingest_managed_source))
        .route(
            "/documents/{id}/sources/{source_id}/content",
            get(read_managed_source),
        )
        .route("/documents/{id}/source-access", get(list_source_access))
        .route(
            "/documents/{id}/source-consents/{request_id}",
            post(decide_symlink_consent),
        )
}
