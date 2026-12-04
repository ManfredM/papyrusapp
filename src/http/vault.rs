// Issue #1461 / DET-PAP-373: the local Vault routes behind Settings › Vault.
// No answer ever carries a key, token or session; the recovery code is
// returned only by the call that makes it.

pub(crate) fn vault_routes() -> Router<AppState> {
    Router::new()
        .route("/vault", get(vault_status))
        .route("/vault/enable", post(vault_enable))
        .route("/vault/confirm-recovery-code", post(vault_confirm_recovery_code))
        .route("/vault/backup", post(vault_back_up_now))
        .route("/vault/recovery-code", post(vault_new_recovery_code))
        .route("/vault/on", post(vault_turn_on))
        .route("/vault/off", post(vault_turn_off))
        .route("/vault/delete", post(vault_delete_copy))
        .route("/vault/disconnect", post(vault_disconnect))
        .route("/vault/writer", post(vault_claim_writer))
        .route("/vault/inspect", post(vault_inspect))
        .route("/vault/restore", post(vault_restore))
        .route("/vault/pair/approve", post(vault_approve_pair))
        .route("/vault/pair/open-browser", post(vault_open_browser))
        .route("/vault/pair/qr", post(vault_pair_qr))
        .route("/vault/devices/revoke", post(vault_revoke_device))
}

fn vault_service() -> Result<Arc<crate::library_vault::service::VaultService>, Box<Response>> {
    crate::library_vault::service::get().ok_or_else(|| {
        Box::new((StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error": "unavailable", "message": "The Vault is not available in this Papyrus."}))).into_response())
    })
}

fn vault_refusal(refusal: crate::library_vault::service::Refusal) -> Response {
    let status = match refusal.error.as_str() {
        "vault_not_open" => StatusCode::FORBIDDEN,
        "network" | "storage_busy" | "storage_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        "failed" | "secret_store" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::CONFLICT,
    };
    (status, Json(refusal)).into_response()
}

fn current_fingerprint(state: &AppState) -> String {
    state.identities.current().identity.fingerprint()
}

async fn vault_disconnect(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let current = current_fingerprint(&state);
    match service.disconnect(&current).await {
        Ok(()) => Json(service.page_as(&current)).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_status(State(state): State<AppState>) -> Response {
    match vault_service() {
        Ok(service) => Json(service.page_with_usage(&current_fingerprint(&state)).await).into_response(),
        Err(response) => *response,
    }
}

async fn vault_enable(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let identity = state.identities.current().identity.clone();
    match service.enable(&identity).await {
        Ok(code) => Json(serde_json::json!({"recovery_code": code, "page": service.page_as(&current_fingerprint(&state))})).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_confirm_recovery_code(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.confirm_recovery_code().await {
        Ok(()) => Json(service.page_as(&current_fingerprint(&state))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_back_up_now(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.back_up_now() {
        Ok(()) => (StatusCode::ACCEPTED, Json(service.page_as(&current_fingerprint(&state)))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_new_recovery_code(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.new_recovery_code().await {
        Ok(code) => Json(serde_json::json!({"recovery_code": code, "page": service.page_as(&current_fingerprint(&state))})).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_turn_on(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.turn_on() {
        Ok(()) => Json(service.page_as(&current_fingerprint(&state))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_turn_off(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.turn_off() {
        Ok(()) => Json(service.page_as(&current_fingerprint(&state))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_delete_copy(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.delete_copy().await {
        Ok(()) => (StatusCode::ACCEPTED, Json(service.page_as(&current_fingerprint(&state)))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_claim_writer(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let identity = state.identities.current().identity.clone();
    match service.claim_writer(&identity).await {
        Ok(()) => Json(service.page_as(&current_fingerprint(&state))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

#[derive(serde::Deserialize)]
struct VaultCode {
    code: String,
}

async fn vault_inspect(Json(body): Json<VaultCode>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.inspect(&body.code).await {
        Ok(summary) => Json(summary).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

/// Restore the inspected backup, then the existing copy restore switches at
/// the next start (DD-177); the previous library stays a library copy.
async fn vault_restore(State(state): State<AppState>) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let Some(handle) = state.protected_library.clone() else {
        return vault_refusal(crate::library_vault::service::Refusal { error: "unavailable".into(), message: "Restoring a library needs the Papyrus app.".into() });
    };
    let copy_id = match service.materialize().await {
        Ok(id) => id,
        Err(refusal) => return vault_refusal(refusal),
    };
    let worker = handle.clone();
    let result = tokio::task::spawn_blocking(move || worker.request_restore(&copy_id)).await;
    // Issue #1566 / #1853: persist the restored Vault key and state only once
    // the switch request succeeds; a refused switch drops the pending restore
    // and leaves any existing Vault state untouched.
    if matches!(result, Ok(Ok(()))) {
        if let Err(refusal) = service.commit_restore() {
            let _ = std::fs::remove_file(service.support().join(".protected-library-request.json"));
            service.restore_ended();
            return vault_refusal(refusal);
        }
    } else {
        service.restore_ended();
    }
    relaunch_response(&handle, result)
}

#[derive(serde::Deserialize)]
struct VaultApprovePairBody {
    code: String,
    #[serde(default)]
    sync_keys: Option<bool>,
}

#[derive(serde::Deserialize, Default)]
struct VaultHandoffBody {
    #[serde(default)]
    sync_keys: Option<bool>,
}

#[derive(serde::Deserialize)]
struct VaultRevokeDeviceBody {
    id: String,
}

async fn vault_approve_pair(
    State(state): State<AppState>,
    Json(body): Json<VaultApprovePairBody>,
) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let include_keys = body.sync_keys.unwrap_or(true);
    match service.approve_browser_pairing(&body.code, include_keys).await {
        Ok(label) => Json(serde_json::json!({
            "approved_label": label,
            "page": service.page_as(&current_fingerprint(&state)),
        })).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}

async fn vault_open_browser(
    State(state): State<AppState>,
    body: Option<Json<VaultHandoffBody>>,
) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let include_keys = body.and_then(|b| b.0.sync_keys).unwrap_or(true);
    let (url, expires_ms) = match service.create_browser_handoff(include_keys).await {
        Ok(pair) => pair,
        Err(refusal) => return vault_refusal(refusal),
    };
    if let Err(err) = crate::library_vault::pairing::open_browser_url(&url).await {
        return vault_refusal(crate::library_vault::service::Refusal {
            error: "failed".into(),
            message: err,
        });
    }
    Json(serde_json::json!({
        "opened": true,
        "expires_ms": expires_ms,
        "page": service.page_as(&current_fingerprint(&state)),
    })).into_response()
}

async fn vault_pair_qr(
    State(_state): State<AppState>,
    body: Option<Json<VaultHandoffBody>>,
) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    let include_keys = body.and_then(|b| b.0.sync_keys).unwrap_or(true);
    let (url, expires_ms) = match service.create_browser_handoff(include_keys).await {
        Ok(pair) => pair,
        Err(refusal) => return vault_refusal(refusal),
    };
    let qr = match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => code,
        Err(_) => return vault_refusal(crate::library_vault::service::Refusal {
            error: "failed".into(),
            message: "Cannot render Vault pairing QR code.".into(),
        }),
    };
    let svg = qr
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .build();
    Json(serde_json::json!({
        "svg": svg,
        "expires_ms": expires_ms,
    })).into_response()
}

async fn vault_revoke_device(
    State(state): State<AppState>,
    Json(body): Json<VaultRevokeDeviceBody>,
) -> Response {
    let service = match vault_service() { Ok(s) => s, Err(r) => return *r };
    match service.revoke_device(&body.id).await {
        Ok(()) => Json(service.page_as(&current_fingerprint(&state))).into_response(),
        Err(refusal) => vault_refusal(refusal),
    }
}
