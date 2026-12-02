//! Authenticated design-workspace routes (SYS-PAP-181).

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;

use crate::api::AppState;
use crate::style_workspace::{
    ContentPreferenceChanges, Envelope, ModelSelection, StyleWorkspaceError,
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenInput {
    request_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StyleModelSelectionInput {
    Choice(crate::model_selection::ModelChoice),
    Legacy(ModelSelection),
}

impl StyleModelSelectionInput {
    fn into_model_selection(self) -> ModelSelection {
        match self {
            Self::Choice(choice) => ModelSelection::from_choice(&choice),
            Self::Legacy(selection) => selection,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreferencesInput {
    request_id: String,
    expected_workspace_revision: u64,
    model_selection: Option<StyleModelSelectionInput>,
    comments_enabled: Option<bool>,
    picker_visibility: Option<PickerVisibilityInput>,
    default_style_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PickerVisibilityInput {
    style_id: String,
    listed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DraftTextInput {
    request_id: String,
    expected_draft_revision: u64,
    ordinary: String,
    #[serde(default)]
    comments: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveInput {
    request_id: String,
    expected_workspace_revision: u64,
    expected_published_versions: std::collections::BTreeMap<String, u32>,
    expected_catalogue_revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConfirmationInput {
    request_id: String,
    expected_workspace_revision: u64,
    action: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiscardInput {
    request_id: String,
    expected_workspace_revision: u64,
    confirmation_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeleteStyleInput {
    request_id: String,
    expected_workspace_revision: u64,
    confirmation_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameStyleInput {
    request_id: String,
    expected_workspace_revision: u64,
    label: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CloseInput {
    request_id: String,
    expected_workspace_revision: u64,
}

fn status_for_ok(ok: bool, code: Option<&str>) -> StatusCode {
    if ok {
        StatusCode::OK
    } else if code == Some("OUT_OF_SCOPE") {
        StatusCode::FORBIDDEN
    } else if code == Some("DEPENDENCY_CONFLICT") || code == Some("BUSY") {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    }
}

impl IntoResponse for StyleWorkspaceError {
    fn into_response(self) -> Response {
        let status = match self {
            StyleWorkspaceError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            StyleWorkspaceError::NotFound => StatusCode::NOT_FOUND,
            StyleWorkspaceError::LimitExceeded => StatusCode::PAYLOAD_TOO_LARGE,
            StyleWorkspaceError::OutOfScope(_) => StatusCode::FORBIDDEN,
            StyleWorkspaceError::Busy
            | StyleWorkspaceError::ReadOnly
            | StyleWorkspaceError::Stopped
            | StyleWorkspaceError::DependencyConflict(_)
            | StyleWorkspaceError::StaleRevision
            | StyleWorkspaceError::IdempotencyConflict => StatusCode::CONFLICT,
            StyleWorkspaceError::Io(_) | StyleWorkspaceError::Corrupt(_) => {
                StatusCode::SERVICE_UNAVAILABLE
            }
        };
        let envelope = Envelope::<serde_json::Value>::fail(
            None,
            None,
            self.code(),
            &self.to_string(),
            self.retryable(),
        );
        (status, Json(envelope)).into_response()
    }
}

#[derive(Deserialize)]
struct ContentChatInput {
    #[serde(rename = "expectedRevision")]
    expected_revision: u64,
    #[serde(rename = "targetStyleId")]
    target_style_id: Option<String>,
    #[serde(rename = "previewOrigin")]
    preview_origin: Option<crate::style_workspace::PreviewOrigin>,
    #[serde(flatten)]
    request: crate::api::ChatDialogRequest,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContentHistoryInput {
    request_id: String,
    expected_workspace_revision: u64,
    direction: String,
}
async fn content_history(
    State(state): State<AppState>,
    Path(w): Path<String>,
    Json(input): Json<ContentHistoryInput>,
) -> Result<Response, StyleWorkspaceError> {
    if !matches!(input.direction.as_str(), "undo" | "redo") {
        return Err(StyleWorkspaceError::InvalidInput(
            "history direction must be undo or redo".into(),
        ));
    }
    Ok(Json(
        state
            .identities
            .current()
            .style_workspaces
            .change_content_history(
                &w,
                input.request_id,
                input.expected_workspace_revision,
                &input.direction,
            )?,
    )
    .into_response())
}
async fn content_conversation(
    State(state): State<AppState>,
    Path(w): Path<String>,
) -> Result<Response, crate::api::ApiError> {
    use crate::authoring::persistence::ConversationPersistence;
    let runtime = state.identities.current();
    Ok(Json(serde_json::json!({"history":runtime.style_workspaces.read_chat(&w)?,"usage":runtime.style_workspaces.read_usage(&w)?})).into_response())
}

// The refusal is the HTTP response itself; boxing it would add an allocation to every refusal.
#[allow(clippy::result_large_err)]
async fn chat_content(
    State(mut state): State<AppState>,
    Path(workspace): Path<String>,
    Json(input): Json<ContentChatInput>,
) -> Result<Response, Response> {
    let runtime = state.identities.current();
    let identities = state.identities.clone();
    let identity = runtime.fingerprint.clone();
    state.conversation_identity = Some(runtime.clone());
    let content = runtime
        .style_workspaces
        .begin_content_session(
            &workspace,
            input.expected_revision,
            input.target_style_id,
            input.preview_origin,
            std::sync::Arc::new(move || identities.current().fingerprint == identity),
        )
        .map_err(IntoResponse::into_response)?;
    crate::api::chat_adapted_content(state, content, input.request)
        .await
        .map_err(IntoResponse::into_response)
}

async fn open_workspace(
    State(state): State<AppState>,
    Json(input): Json<OpenInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let default_choice = crate::api::identity_default_writing_choice(&state);
    let envelope = runtime.style_workspaces.open_content_with_default(
        &state.designs,
        input.request_id,
        default_choice.as_ref(),
    )?;
    if envelope.ok {
        if let Some(id) = envelope.data.as_ref().and_then(|data| data["id"].as_str()) {
            runtime.style_workspaces.admit_sources(id)?;
        }
    }
    let status = if envelope.ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    Ok((status, Json(envelope)).into_response())
}

async fn get_workspace(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let data = runtime.style_workspaces.content_view(&workspace_id)?;
    let envelope = Envelope::ok(
        None,
        data["revision"]
            .as_u64()
            .ok_or(StyleWorkspaceError::NotFound)?,
        data,
    );
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

async fn patch_preferences(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    Json(input): Json<PreferencesInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.content_preferences(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
        ContentPreferenceChanges::new(
            input
                .model_selection
                .map(StyleModelSelectionInput::into_model_selection),
            input.comments_enabled,
            input
                .picker_visibility
                .map(|preference| (preference.style_id, preference.listed)),
            input.default_style_id,
        ),
    )?;
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

async fn patch_draft_text(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    Json(input): Json<DraftTextInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.patch_content_draft_text(
        &workspace_id,
        input.request_id,
        input.expected_draft_revision,
        input.ordinary,
        input.comments,
    )?;
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SpecimenQuery {
    expected_style_revision: u64,
}
async fn get_specimen(
    State(state): State<AppState>,
    Path((w, id)): Path<(String, String)>,
    Query(query): Query<SpecimenQuery>,
) -> Result<Response, StyleWorkspaceError> {
    Ok(Json(
        state
            .identities
            .current()
            .style_workspaces
            .content_specimen(&w, &id, query.expected_style_revision)?,
    )
    .into_response())
}

async fn post_save(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    Json(input): Json<SaveInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.save_content(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
        input.expected_published_versions,
        input.expected_catalogue_revision,
    )?;
    let code = envelope.error.as_ref().map(|error| error.code.as_str());
    Ok((status_for_ok(envelope.ok, code), Json(envelope)).into_response())
}

async fn post_confirmation(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    Json(input): Json<ConfirmationInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.issue_confirmation(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
        input.action,
    )?;
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

async fn post_discard(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    Json(input): Json<DiscardInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.discard_content(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
        input.confirmation_id,
    )?;
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

async fn delete_style(
    State(state): State<AppState>,
    Path((workspace_id, style_id)): Path<(String, String)>,
    Json(input): Json<DeleteStyleInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.delete_content_style(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
        style_id,
        input.confirmation_id,
    )?;
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

async fn patch_style(
    State(state): State<AppState>,
    Path((workspace_id, style_id)): Path<(String, String)>,
    Json(input): Json<RenameStyleInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.rename_content_style(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
        style_id,
        input.label,
    )?;
    Ok((StatusCode::OK, Json(envelope)).into_response())
}

async fn post_close(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    Json(input): Json<CloseInput>,
) -> Result<Response, StyleWorkspaceError> {
    let runtime = state.identities.current();
    let envelope = runtime.style_workspaces.close_content(
        &workspace_id,
        input.request_id,
        input.expected_workspace_revision,
    )?;
    let code = envelope.error.as_ref().map(|error| error.code.as_str());
    Ok((status_for_ok(envelope.ok, code), Json(envelope)).into_response())
}

pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new()
        .route(
            "/design-workspaces/{workspace_id}/previews",
            post(register_preview),
        )
        .route(
            "/design-workspaces/{workspace_id}/preview-selections",
            post(select_preview),
        )
        .route("/design-workspaces", post(open_workspace))
        .route("/design-workspaces/{workspace_id}", get(get_workspace))
        .route(
            "/design-workspaces/{workspace_id}/preferences",
            patch(patch_preferences),
        )
        .route("/design-workspaces/{workspace_id}/chat", post(chat_content))
        .route(
            "/design-workspaces/{workspace_id}/conversation",
            get(content_conversation),
        )
        .route(
            "/design-workspaces/{workspace_id}/history",
            post(content_history),
        )
        .route(
            "/design-workspaces/{workspace_id}/draft-text",
            patch(patch_draft_text),
        )
        .route(
            "/design-workspaces/{workspace_id}/styles/{style_id}/specimen",
            get(get_specimen),
        )
        .route(
            "/design-workspaces/{workspace_id}/styles/{style_id}",
            patch(patch_style).delete(delete_style),
        )
        .route("/design-workspaces/{workspace_id}/save", post(post_save))
        .route(
            "/design-workspaces/{workspace_id}/confirmations",
            post(post_confirmation),
        )
        .route(
            "/design-workspaces/{workspace_id}/discard",
            post(post_discard),
        )
        .route("/design-workspaces/{workspace_id}/close", post(post_close))
}

async fn register_preview(
    State(state): State<AppState>,
    Path(w): Path<String>,
    Json(input): Json<crate::style_workspace::RegisterPreview>,
) -> Result<Response, StyleWorkspaceError> {
    Ok(Json(
        state
            .identities
            .current()
            .style_workspaces
            .register_preview(&w, input)?,
    )
    .into_response())
}
async fn select_preview(
    State(state): State<AppState>,
    Path(w): Path<String>,
    Json(input): Json<crate::style_workspace::SelectPreview>,
) -> Result<Response, StyleWorkspaceError> {
    Ok(Json(
        state
            .identities
            .current()
            .style_workspaces
            .select_preview(&w, input)?,
    )
    .into_response())
}
