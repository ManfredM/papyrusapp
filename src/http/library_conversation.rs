//! REQ-PAP-356 / DET-PAP-349: authenticated adapters over the common conversation.
use crate::api::{ApiError, AppState};
use crate::authoring::persistence::ConversationPersistence;
use crate::http::document_scope::DocumentState;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/library/workspaces", post(open))
        .route("/library/workspaces/current", get(current))
        .route("/library/workspaces/{workspace_id}", get(view))
        .route("/library/workspaces/{workspace_id}/binding", patch(bind))
        .route(
            "/library/workspaces/{workspace_id}/preferences",
            patch(preferences),
        )
        .route(
            "/library/workspaces/{workspace_id}/conversation",
            get(conversation).delete(clear),
        )
        .route("/library/workspaces/{workspace_id}/chat", post(chat))
        .route(
            "/library/workspaces/{workspace_id}/navigation/{request_id}",
            post(navigation),
        )
}
async fn open(State(state): State<AppState>) -> Result<Response, ApiError> {
    let runtime = state.identities.current();
    let view = runtime.library_conversation.open()?;
    runtime.library_conversation.admit_sources(&view.id)?;
    Ok(Json(view).into_response())
}
async fn current(State(state): State<AppState>) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .identities
            .current()
            .library_conversation
            .inspect_current()?,
    )
    .into_response())
}
async fn view(State(state): State<AppState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    Ok(Json(state.identities.current().library_conversation.view(&id)?).into_response())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    binding_generation: u64,
    folder_id: Option<String>,
    query: String,
    selected_ids: Vec<String>,
}
async fn bind(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Binding>,
) -> Result<Response, ApiError> {
    let runtime = state.identities.current();
    Ok(Json(runtime.library_conversation.bind(
        &id,
        input.binding_generation,
        input.folder_id,
        input.query,
        input.selected_ids,
        &runtime,
    )?)
    .into_response())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    model_selection: Option<crate::model_selection::ModelChoice>,
    composer_draft: Option<String>,
}
async fn preferences(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Preferences>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .identities
            .current()
            .library_conversation
            .preferences(&id, input.model_selection, input.composer_draft)?,
    )
    .into_response())
}
async fn conversation(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let runtime = state.identities.current();
    Ok(Json(json!({"history":runtime.library_conversation.read_chat(&id)?,"usage":runtime.library_conversation.read_usage(&id)?})).into_response())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clear {
    binding_generation: u64,
}
/// REQ-PAP-356 / DET-PAP-349 (issue #1462): delete the Library chat to start
/// over. The store's checks run first, so a refused delete takes no provider
/// lease; the provider-held continuation of this owner goes with the
/// transcript, exactly as a deleted document's does.
async fn clear(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<Clear>,
) -> Result<Response, ApiError> {
    let runtime = state.identities.current();
    runtime
        .library_conversation
        .admit_clear(&id, input.binding_generation)?;
    let key = crate::llm::ConversationKey {
        profile_dir: runtime.profile_dir.clone(),
        document_id: id.clone(),
    };
    let mut cleanup = crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::DeleteDocument(key),
        None,
    )
    .await
    .map_err(ApiError::BadRequest)?;
    let view = runtime
        .library_conversation
        .clear(&id, input.binding_generation)?;
    let _ =
        crate::library_fs::remove_file(crate::shield::store::table_path(&runtime.profile_dir, &id));
    cleanup.after_delete().map_err(ApiError::BadRequest)?;
    cleanup.finish().map_err(ApiError::BadRequest)?;
    Ok(Json(view).into_response())
}
#[derive(Deserialize)]
struct ChatInput {
    binding_generation: u64,
    #[serde(flatten)]
    request: crate::api::ChatDialogRequest,
}
async fn chat(
    DocumentState(mut state): DocumentState,
    Path(id): Path<String>,
    Json(input): Json<ChatInput>,
) -> Result<Response, ApiError> {
    let runtime = state.identities.current();
    state.conversation_identity = Some(runtime.clone());
    let content = runtime.library_conversation.begin_with_mentions(
        state.clone(),
        &id,
        input.binding_generation,
        input.request.mentions(),
    )?;
    crate::api::chat_adapted_content(state, content, input.request).await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Navigation {
    binding_generation: u64,
    allowed: bool,
    reason: String,
}
async fn navigation(
    State(state): State<AppState>,
    Path((id, request)): Path<(String, String)>,
    Json(input): Json<Navigation>,
) -> Result<Response, ApiError> {
    state
        .identities
        .current()
        .library_conversation
        .navigation_decision(
            &id,
            &request,
            input.binding_generation,
            input.allowed,
            input.reason,
        )?;
    Ok(Json(json!({"ok":true})).into_response())
}
