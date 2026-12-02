//! REQ-PAP-355: translation only; preparation remains service-owned.
use crate::api::{ApiError, AppState};
use crate::http::document_scope::DocumentState;
use crate::library_preparation::{Configuration, ConfigurationPatch};
use axum::{
    extract::{Path, State},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};

fn snapshot(state: &AppState) -> Value {
    let runtime = state.identities.current();
    runtime.library_preparation.start(state.models.clone());
    let entries = state.models.snapshot();
    let models = entries
        .iter()
        .filter(|e| !state.models.hosted_automatic(e))
        .map(|entry| {
            json!({
                "id":entry.id,"provider":entry.provider,"label":entry.label,
                "available":entry.client.is_some(),"reason":entry.unavailable_reason,
                "local":crate::config::serving_origin(&entry.provider).is_some_and(|o|o.local),
                // REQ-PAP-404 / DET-PAP-407: the levels this choice offers.
                "thinking":crate::function_model::projection(&state.models, &entries, entry)
            })
        })
        .collect::<Vec<_>>();
    json!({"identity":runtime.fingerprint,"status":runtime.library_preparation.status(),"models":models})
}
async fn read(State(state): State<AppState>) -> Json<Value> {
    Json(snapshot(&state))
}
async fn save(
    State(state): State<AppState>,
    Json(configuration): Json<Configuration>,
) -> Result<Json<Value>, ApiError> {
    let runtime = state.identities.sensitive().await;
    runtime
        .library_preparation
        .configure(configuration, &state.models)
        .map_err(ApiError::BadRequest)?;
    runtime.library_preparation.start(state.models.clone());
    Ok(Json(snapshot(&state)))
}
// REQ-PAP-355 / issue #1009: Settings sends only the changed fields.
async fn update(
    State(state): State<AppState>,
    Json(patch): Json<ConfigurationPatch>,
) -> Result<Json<Value>, ApiError> {
    let runtime = state.identities.sensitive().await;
    runtime
        .library_preparation
        .update(patch, &state.models)
        .map_err(ApiError::BadRequest)?;
    runtime.library_preparation.start(state.models.clone());
    Ok(Json(snapshot(&state)))
}
async fn retry(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let runtime = state.identities.sensitive().await;
    runtime
        .library_preparation
        .retry()
        .map_err(ApiError::BadRequest)?;
    Ok(Json(snapshot(&state)))
}
async fn summary(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        state.identity_runtime().library_preparation.summary(&id)?,
    ))
}
pub(crate) fn routes(state: &AppState) -> Router<AppState> {
    let identities = state.identities.clone();
    let models = state.models.clone();
    tokio::spawn(async move {
        identities.resume_library_preparation(models).await;
    });
    Router::new()
        .route("/library/preparation", get(read).put(save).patch(update))
        .route("/library/preparation/retry", post(retry))
        .route("/documents/{id}/library-summary", get(summary))
}
