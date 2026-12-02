//! Legacy provider URLs retained at the HTTP compatibility edge.
use crate::api::{ApiError, AppState};
use crate::http::document_scope::DocumentState;
use crate::llm::openai::insights::{prepare_document_insight, read_document_insight};
use crate::provider_runtime::{prepare_cleanup, ContextAction};
use axum::{
    extract::Path,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde_json::json;
async fn prepare_document_insight_route(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    if document.meta.immutable {
        return Ok(Json(json!({ "available": false, "reason": "ineligible" })).into_response());
    }
    let available = prepare_document_insight(state.models.clone(), ctx, &id)
        .await
        .is_some();
    Ok(Json(json!({ "available": available })).into_response())
}

async fn document_insight_status(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    let Some(insight) = read_document_insight(&ctx, &id) else {
        return Ok(Json(json!({ "available": false })).into_response());
    };
    Ok(Json(json!({
        "available": true,
        "summary": insight.summary,
        "kind": insight.kind,
        "structural_complexity": insight.structural_complexity,
        "likely_operations": insight.likely_operations,
        "accumulated_edit_bytes": insight.accumulated_edit_bytes,
        "refresh_threshold_bytes": insight.refresh_threshold_bytes,
        "model": insight.model,
        "created_at": insight.created_at,
        "usage": insight.usage,
    }))
    .into_response())
}

async fn clear_openai_context_route(
    DocumentState(state): DocumentState,
) -> Result<Response, ApiError> {
    let _guard = prepare_cleanup(
        &state.provider_host(),
        &ContextAction::ReleaseAll,
        Some("openai"),
    )
    .await
    .map_err(ApiError::BadRequest)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
async fn openai_context_diagnostics_route() -> Json<serde_json::Value> {
    Json(json!({"events":crate::llm::openai::lifecycle_diagnostics()}))
}
async fn clear_document_provider_context(
    DocumentState(state): DocumentState,
    Path((id, provider)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if crate::provider_runtime::policy(&provider).provider() != provider {
        return Err(ApiError::BadRequest(format!(
            "provider '{provider}' owns no retained context lifecycle"
        )));
    }
    let runtime = state.identity_runtime();
    if state.conversation_identity.is_none() {
        runtime.store.read(&id)?;
    }
    let key = crate::llm::ConversationKey {
        profile_dir: runtime.profile_dir.clone(),
        document_id: id,
    };
    let _guard = prepare_cleanup(
        &state.provider_host(),
        &ContextAction::ReleaseDocument(key),
        Some(&provider),
    )
    .await
    .map_err(ApiError::BadRequest)?;
    Ok(Json(json!({"cleanup":"confirmed"})))
}

async fn clear_grok_document_context(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    clear_document_provider_context(DocumentState(state), Path((id, "xai".to_string()))).await
}
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/design-workspaces/{workspace_id}/provider-context/{provider}",
            delete(clear_document_provider_context),
        )
        .route(
            "/library/workspaces/{workspace_id}/provider-context/{provider}",
            delete(clear_document_provider_context),
        )
        .route(
            "/documents/{id}/openai-insight",
            get(document_insight_status),
        )
        .route(
            "/documents/{id}/openai-insight/prepare",
            post(prepare_document_insight_route),
        )
        .route(
            "/openai-context",
            get(openai_context_diagnostics_route).delete(clear_openai_context_route),
        )
        .route(
            "/documents/{id}/provider-context/{provider}",
            delete(clear_document_provider_context),
        )
        .route(
            "/documents/{id}/grok-context",
            delete(clear_grok_document_context),
        )
}
