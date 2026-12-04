// Owner-only loopback control; no companion enrollment capability in status.
fn companion_routes() -> Router<AppState> {
    Router::new()
        .route("/companion", get(companion_status))
        .route(
            "/companion/pair",
            post(companion_pair).delete(companion_cancel),
        )
        .route("/companion/devices/{id}", delete(companion_disconnect))
}

async fn companion_status(State(state):State<AppState>) -> Result<Json<serde_json::Value>,ApiError> {
    if !state.identities.companion_started() {return Ok(Json(json!({"started":false,"pairing_active":false,"devices":[]})));}
    let server=state.identities.companion().await.map_err(|e|ApiError::BadRequest(e.to_string()))?;
    let (pairing_active, devices) = server.checked_owner_status().await.map_err(|e|ApiError::BadRequest(e.to_string()))?;
    let devices: Vec<serde_json::Value> = devices
        .into_iter()
        .map(|device| {
            json!({
                "fingerprint": device.fingerprint,
                "name": device.name,
                "paired_at": device.paired_at,
                "last_used": device.last_used,
                "access_key": "settings.deviceAccess",
            })
        })
        .collect();
    Ok(Json(json!({"started":true,"pairing_active":pairing_active,"devices":devices})))
}
async fn companion_pair(State(state):State<AppState>) -> Result<Json<serde_json::Value>,ApiError> {
    let server=state.identities.companion().await.map_err(|e|ApiError::BadRequest(e.to_string()))?;
    let code=server.pairing().await.map_err(|e|ApiError::BadRequest(e.to_string()))?;
    let payload=serde_json::to_string(&code).map_err(|_|ApiError::BadRequest("Cannot encode pairing code".into()))?;
    let qr=qrcode::QrCode::new(payload.as_bytes()).map_err(|_|ApiError::BadRequest("Cannot render pairing code".into()))?;
    let svg=qr.render::<qrcode::render::svg::Color>().min_dimensions(280,280).build();
    Ok(Json(json!({"svg":svg,"expires_at":code.expires_at,"access_key":"settings.pairAccess"})))
}
async fn companion_cancel(State(state):State<AppState>) -> Result<Json<serde_json::Value>,ApiError> {
    if let Some(server)=state.identities.companion.get() {server.cancel_pairing().await;}
    Ok(Json(json!({"ok":true})))
}
async fn companion_disconnect(State(state):State<AppState>,Path(id):Path<String>) -> Result<Json<serde_json::Value>,ApiError> {
    let server=state.identities.companion().await.map_err(|e|ApiError::BadRequest(e.to_string()))?;
    server.disconnect(&id).await.map_err(|e|ApiError::BadRequest(e.to_string()))?;
    Ok(Json(json!({"ok":true})))
}
