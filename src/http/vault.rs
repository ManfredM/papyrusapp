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
