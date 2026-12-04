//! REQ-PAP-365 / DET-PAP-359 (issue #1092): append the finished conversation
//! to the document it was opened from, as one versioned, undoable change.
use crate::ambient::registry::Live;
use crate::ambient::render::{self, Copy};
use crate::ambient::session::Phase;
use crate::api::{ApiError, AppState};
use crate::store::{HistoryKind, StoreError};
use axum::{
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
use std::sync::Arc;

/// `back` is the phase the session returns to when the write fails.
pub(crate) async fn finish(
    state: &AppState,
    live: &Arc<Live>,
    copy: &Copy,
    back: Phase,
) -> Result<Response, ApiError> {
    if copy.heading.trim().is_empty() || copy.heading.len() > 512 || copy.segment.len() > 512 {
        live.update(|core| core.settle_finish(false, back), Clone::clone)
            .map_err(ApiError::BadRequest)?;
        return Err(ApiError::BadRequest(
            "A heading for the conversation is required".into(),
        ));
    }
    let runtime = state.identity_runtime();
    let id = live.document_id();
    let session_id = live.id();
    let Some(section) = live.read(|core| render::section(&session_id, &core.timeline, copy)) else {
        live.update(|core| core.settle_finish(true, back), Clone::clone)
            .map_err(ApiError::BadRequest)?;
        return Ok(Json(json!({ "inserted": false, "reason": "empty" })).into_response());
    };
    let mut resolve = |design: &str| {
        state
            .designs
            .css(design)
            .map(str::to_owned)
            .map_err(|error| StoreError::Corrupt(error.to_string()))
    };
    // A version conflict means someone else saved first: read again and append
    // to their body rather than overwrite it.
    let written = loop {
        let current = match runtime.store.read(&id) {
            Ok(document) => document,
            Err(error) => break Err(error),
        };
        let Some(body) = render::append(&current.body_html, &session_id, &section) else {
            break Ok(current.body_html);
        };
        let token = match runtime.store.version_token(&id) {
            Ok(token) => token,
            Err(error) => break Err(error),
        };
        match runtime.store.update_with_css_resolver(
            &id,
            None,
            Some(&body),
            Some(&token),
            HistoryKind::Direct,
            &mut resolve,
        ) {
            Ok(_) => break Ok(body),
            Err(StoreError::VersionMismatch { .. }) => continue,
            Err(error) => break Err(error),
        }
    };
    let body = match written {
        Ok(body) => body,
        Err(error) => {
            live.update(|core| core.settle_finish(false, back), Clone::clone)
                .map_err(ApiError::BadRequest)?;
            return Err(error.into());
        }
    };
    runtime.document_search.schedule_upsert(id.clone());
    state.helpers.sync_body(&id, &body);
    crate::provider_runtime::document_changed(state.provider_host(), runtime.clone(), &id, &body);
    state.identities.publish_document_event(
        &runtime.fingerprint,
        "local",
        &id,
        crate::document_events::DocumentEventKind::DocumentChanged,
        Some(crate::document_events::sha256_hex(body.as_bytes())),
        runtime.store.read(&id).ok().map(|d| d.meta.modified),
    );
    live.update(|core| core.settle_finish(true, back), Clone::clone)
        .map_err(ApiError::BadRequest)?;
    let token = runtime.store.version_token(&id)?;
    Ok(Json(json!({ "inserted": true, "version": token.encode() })).into_response())
}
