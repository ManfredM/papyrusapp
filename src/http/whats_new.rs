// REQ-PAP-391 / DET-PAP-389 (issue #1531): What's new after an update. The
// version last used belongs to the application instance (the data directory).

pub(crate) fn whats_new_routes() -> Router<AppState> {
    Router::new()
        .route("/whats-new", get(whats_new_state))
        .route("/whats-new/seen", post(whats_new_seen))
}

async fn whats_new_state(State(state): State<AppState>) -> Json<crate::whats_new::WhatsNew> {
    Json(crate::whats_new::state(state.identities.data_dir()))
}

async fn whats_new_seen(
    State(state): State<AppState>,
) -> Result<Json<crate::whats_new::WhatsNew>, ApiError> {
    let data_dir = state.identities.data_dir();
    crate::whats_new::mark_seen(data_dir, crate::whats_new::running_version())
        .map_err(|error| ApiError::Identities(crate::identities::IdentitiesError::Io(error)))?;
    Ok(Json(crate::whats_new::state(data_dir)))
}
