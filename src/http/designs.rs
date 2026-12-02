//! Design catalogue HTTP translation (issue #418).

use crate::api::{ApiError, AppState};
use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};

async fn list_designs(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    let catalogue = state
        .identities
        .current()
        .style_workspaces
        .picker_catalogue(&state.designs)
        .map_err(|e| ApiError::Design(crate::designs::DesignError::Load(e.to_string())))?;
    Ok(Json(catalogue))
}

async fn design_css(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let catalogue = state
        .identities
        .current()
        .style_workspaces
        .published_catalogue(&state.designs)
        .map_err(|e| ApiError::Design(crate::designs::DesignError::Load(e.to_string())))?;
    let css = catalogue.css(&name)?.to_string();
    Ok(([(header::CONTENT_TYPE, "text/css; charset=utf-8")], css).into_response())
}

pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new()
        .route("/designs", get(list_designs))
        .route("/designs/{name}/css", get(design_css))
        .merge(crate::http::design_workspaces::authenticated_router())
}
