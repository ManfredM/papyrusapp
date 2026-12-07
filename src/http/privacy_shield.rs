//! REQ-PAP-379 / DET-PAP-377: the privacy shield's model state, its approved
//! preparation and each conversation's choice. There is no installation-wide
//! switch (owner decision, 10 November 2026).

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use super::document_scope::DocumentState;
use crate::api::{ApiError, AppState};
use crate::shield::pin::{self, Phase, ShieldPin};
use crate::shield::store::{self, Choice};

fn available(state: &AppState) -> Result<(), ApiError> {
    state
        .models
        .privacy_shield_dir()
        .map(|_| ())
        .ok_or_else(|| ApiError::BadRequest("this build has no privacy shield".into()))
}

async fn model_state(pin: &ShieldPin) -> Value {
    let hub = pin::hub_cache_dir();
    let candidate = pin.clone();
    let ready = tokio::task::spawn_blocking(move || candidate.ready(&hub))
        .await
        .unwrap_or(false);
    let preparation = pin::snapshot();
    let (state, reason) = if ready {
        ("ready", None)
    } else {
        match &preparation.phase {
            Phase::Running => ("preparing", None),
            Phase::Failed { reason } if reason == pin::UNHOSTED => {
                ("unhosted", Some(reason.clone()))
            }
            Phase::Failed { reason } => ("failed", Some(reason.clone())),
            _ if !pin.hosted() => ("unhosted", Some(pin::UNHOSTED.to_string())),
            _ => ("absent", None),
        }
    };
    let mut value = json!({
        "state": state,
        "bytes": pin.bytes,
        "done": if ready { pin.bytes } else { preparation.done },
        "total": pin.bytes,
    });
    if let Some(reason) = reason {
        value["reason"] = json!(reason);
    }
    value
}

async fn status() -> Result<Value, ApiError> {
    let pin = ShieldPin::from_env_or_shipped().map_err(ApiError::BadRequest)?;
    Ok(json!({
        "model": model_state(&pin).await,
        "helper_running": crate::shield::helper::running().await,
    }))
}

async fn get_shield(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    available(&state)?;
    Ok(Json(status().await?))
}

async fn prepare_shield(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    available(&state)?;
    let pin = ShieldPin::from_env_or_shipped().map_err(ApiError::BadRequest)?;
    pin::start(
        pin,
        pin::hub_cache_dir(),
        crate::speech::acquire::endpoint_from_env(),
    );
    Ok(Json(status().await?))
}

async fn get_document_shield(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    available(&state)?;
    let ctx = state.identity_runtime();
    let choice = store::document_choice(&ctx.profile_dir, &id).map_err(ApiError::BadRequest)?;
    let table = crate::shield::table::Table::load(&store::table_path(&ctx.profile_dir, &id))
        .map_err(ApiError::BadRequest)?;
    let placeholders: Vec<Value> = table
        .entries
        .iter()
        .map(|entry| json!({"placeholder": entry.placeholder(), "kind": entry.kind, "value": entry.value}))
        .collect();
    Ok(Json(json!({
        "choice": choice,
        "effective": choice.unwrap_or(Choice::AsWritten),
        "model": status().await?["model"].clone(),
        "placeholders": placeholders,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentChoice {
    choice: Option<String>,
}

async fn put_document_shield(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(update): Json<DocumentChoice>,
) -> Result<Json<Value>, ApiError> {
    let choice = match update.choice {
        Some(raw) => Some(
            Choice::parse(&raw)
                .ok_or_else(|| ApiError::BadRequest(format!("unknown privacy choice '{raw}'")))?,
        ),
        None => None,
    };
    available(&state)?;
    let ctx = state.identity_runtime();
    store::set_document_choice(&ctx.profile_dir, &id, choice).map_err(ApiError::BadRequest)?;
    ctx.library_preparation.on_privacy_shield_changed(&id);
    get_document_shield(DocumentState(state), Path(id)).await
}

pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new()
        .route("/privacy-shield", get(get_shield))
        .route("/privacy-shield/prepare", post(prepare_shield))
        .route(
            "/documents/{id}/privacy-shield",
            get(get_document_shield).put(put_document_shield),
        )
}
