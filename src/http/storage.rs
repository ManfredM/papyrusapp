pub(crate) fn storage_routes() -> Router<AppState> {
    // REQ-PAP-413 / DET-PAP-417: where protected storage is deferred, every
    // action that would choose, move, take over or verify refuses before it
    // runs; status and reveal keep working.
    let protection = Router::new()
        .route("/storage/verify", post(verify_storage))
        .route("/storage/retry", post(verify_storage))
        .route("/storage/takeover", post(take_over_storage))
        .route("/storage/change", post(change_storage_location))
        .route("/storage/icloud", post(use_icloud_storage))
        .route("/storage/local", post(return_storage_to_local))
        .route("/storage/discovered/keep", post(keep_discovered_library))
        .route("/storage/discovered/use", post(use_discovered_library))
        .route("/storage/replace", post(replace_occupied_library))
        .route("/storage/copies/{id}/restore", post(restore_library_copy))
        .route_layer(axum::middleware::from_fn(refuse_where_protection_unavailable));
    Router::new()
        .route("/storage", get(storage_status))
        .route("/storage/reveal", post(reveal_storage_location))
        .route("/storage/request/dismiss", post(dismiss_library_request))
        .merge(protection)
}

async fn refuse_where_protection_unavailable(
    request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    if !crate::platform::protected_storage_available() {
        return protection_unavailable();
    }
    next.run(request).await
}

/// REQ-PAP-413: `409 {error}` with the plain fact.
pub(crate) fn protection_unavailable() -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({"error": crate::platform::PROTECTED_STORAGE_UNAVAILABLE})),
    )
        .into_response()
}

/// REQ-PAP-413: every status answer says whether protection is available here.
fn with_protection_availability(mut status: serde_json::Value) -> serde_json::Value {
    if let Some(object) = status.as_object_mut() {
        object.insert(
            "protection_available".into(),
            crate::platform::protected_storage_available().into(),
        );
    }
    status
}

/// REQ-PAP-291 / DET-PAP-291 (issue #1309): an occupied destination answers
/// `409 {error: "destination_occupied", destination, this_mac}`; every other
/// failure keeps the existing `409 {error}`.
fn storage_failure(
    handle: &crate::protected_library::ProtectedLibraryHandle,
    error: String,
) -> Response {
    if let Some(summary) = crate::protected_library::occupied_summary(&error) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "destination_occupied",
                "destination": summary,
                "this_mac": handle.this_mac(),
            })),
        )
            .into_response();
    }
    if let Some(message) = error.strip_prefix(crate::protected_library::LIBRARY_MOVED_ON_PREFIX) {
        handle.request_relaunch();
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "library_moved_on", "message": message.trim()})),
        )
            .into_response();
    }
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({"error": error})),
    )
        .into_response()
}

pub(crate) async fn use_icloud_storage(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let worker = handle.clone();
    match tokio::task::spawn_blocking(move || worker.migrate_to_icloud()).await {
        Ok(Ok(status)) => Json(handle.status_json_for(status)).into_response(),
        Ok(Err(error)) => storage_failure(&handle, error),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

/// DET-PAP-291 Keep: record the declined library and answer the status.
pub(crate) async fn keep_discovered_library(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let worker = handle.clone();
    match tokio::task::spawn_blocking(move || worker.keep_discovered()).await {
        Ok(Ok(())) => Json(handle.status_json()).into_response(),
        Ok(Err(error)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": error})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

/// DET-PAP-364: Use and Restore record a request, answer
/// `202 {relaunching: true}` and end the server with status 75.
fn relaunch_response(
    handle: &Arc<crate::protected_library::ProtectedLibraryHandle>,
    result: Result<Result<(), String>, tokio::task::JoinError>,
) -> Response {
    match result {
        Ok(Ok(())) => {
            handle.request_relaunch();
            (
                StatusCode::ACCEPTED,
                Json(serde_json::json!({"relaunching": true})),
            )
                .into_response()
        }
        Ok(Err(error)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": error})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

/// The optional `{source, library_id, generation}` body of Use and Replace.
fn library_choice(
    body: &[u8],
) -> Result<Option<crate::protected_library::LibraryChoice>, Box<Response>> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice(body).map(Some).map_err(|error| {
        Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": format!("invalid library choice: {error}")})),
            )
                .into_response(),
        )
    })
}

pub(crate) async fn use_discovered_library(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let choice = match library_choice(&body) {
        Ok(choice) => choice,
        Err(response) => return *response,
    };
    let worker = handle.clone();
    let result = tokio::task::spawn_blocking(move || worker.use_discovered(choice.as_ref())).await;
    relaunch_response(&handle, result)
}

pub(crate) async fn restore_library_copy(
    State(state): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let worker = handle.clone();
    let result = tokio::task::spawn_blocking(move || worker.request_restore(&id)).await;
    relaunch_response(&handle, result)
}

/// DET-PAP-287 Replace, in the running process.
pub(crate) async fn replace_occupied_library(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let choice = match library_choice(&body) {
        Ok(choice) => choice,
        Err(response) => return *response,
    };
    let worker = handle.clone();
    match tokio::task::spawn_blocking(move || worker.replace_destination(choice.as_ref())).await {
        Ok(Ok(status)) => Json(handle.status_json_for(status)).into_response(),
        Ok(Err(error)) => storage_failure(&handle, error),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

pub(crate) async fn dismiss_library_request(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    match handle.dismiss_request() {
        Ok(()) => Json(handle.status_json()).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error})),
        )
            .into_response(),
    }
}

pub(crate) async fn take_over_storage(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.as_ref() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let _mutation = handle.lock_mutation().await;
    let library = match handle.active() {
        Ok(Some(library)) => library,
        Ok(None) => return (StatusCode::CONFLICT, Json(serde_json::json!({"error": "This local library has no writer lease to take over."}))).into_response(),
        Err(error) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"error": error}))).into_response(),
    };
    match tokio::task::spawn_blocking(move || library.take_over()).await {
        Ok(Ok(status)) => Json(handle.status_json_for(status)).into_response(),
        Ok(Err(error)) => storage_failure(handle, error),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

pub(crate) async fn storage_status(State(state): State<AppState>) -> Response {
    match state.protected_library.as_ref() {
        Some(handle) => Json(with_protection_availability(handle.status_json())).into_response(),
        None => Json(with_protection_availability(serde_json::json!({
            "backend": "Local library",
            "display_location": "Application Support",
            "state": "local",
            "protected": false
        })))
        .into_response(),
    }
}

pub(crate) async fn verify_storage(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.as_ref() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "This library has no verified selected-folder generation."})),
        ).into_response();
    };
    match handle.verify().await {
        Ok(status) => Json(handle.status_json_for(status)).into_response(),
        Err(error) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error":error})),
        )
            .into_response(),
    }
}

pub(crate) async fn change_storage_location(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let selected =
        match tokio::task::spawn_blocking(crate::native_paths::choose_storage_directory).await {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({"error": error.to_string()})),
                )
                    .into_response()
            }
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({"error": error.to_string()})),
                )
                    .into_response()
            }
        };
    let Some(selected) = selected else {
        return Json(handle.status_json()).into_response();
    };
    let worker = handle.clone();
    match tokio::task::spawn_blocking(move || worker.migrate_to_folder(&selected)).await {
        Ok(Ok(status)) => Json(handle.status_json_for(status)).into_response(),
        Ok(Err(error)) => storage_failure(&handle, error),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

pub(crate) async fn return_storage_to_local(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.clone() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let worker = handle.clone();
    match tokio::task::spawn_blocking(move || worker.return_to_local()).await {
        Ok(Ok(status)) => Json(handle.status_json_for(status)).into_response(),
        Ok(Err(error)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": error})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

pub(crate) async fn reveal_storage_location(State(state): State<AppState>) -> Response {
    let Some(handle) = state.protected_library.as_ref() else {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "Protected storage is unavailable."})),
        )
            .into_response();
    };
    let path = match handle.reveal_path() {
        Ok(path) => path,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": error})),
            )
                .into_response()
        }
    };
    match tokio::task::spawn_blocking(move || crate::native_paths::reveal_in_finder(&path)).await {
        Ok(Ok(())) => Json(serde_json::json!({"revealed": true})).into_response(),
        Ok(Err(error)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

tokio::task_local! {
    static RECORDED_FAILURE: std::cell::Cell<bool>;
}

/// Issue #1575 / DET-PAP-341: a handler that has durably recorded its own
/// failure (a terminal chat turn) marks it, so `publish_mutation` saves that
/// record instead of refusing the library. Outside the scope it does nothing.
pub(crate) fn record_failed_outcome() {
    let _ = RECORDED_FAILURE.try_with(|recorded| recorded.set(true));
}

/// Run `work` in a fresh recorded-failure scope and report the flag.
#[cfg(test)]
pub(crate) async fn recorded_failure_in_scope<F: std::future::Future>(work: F) -> bool {
    RECORDED_FAILURE
        .scope(std::cell::Cell::new(false), async {
            work.await;
            RECORDED_FAILURE.with(|recorded| recorded.get())
        })
        .await
}

/// DET-PAP-289: hold a successful mutating response until its complete
/// protected generation has been published and reopened. GET/HEAD and the
/// repair endpoint itself do not create generations.
pub(crate) async fn publish_mutation(
    State(handle): State<Option<Arc<crate::protected_library::ProtectedLibraryHandle>>>,
    request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    // REQ-PAP-346 / DET-PAP-341: cancellation only clears an in-memory
    // capability. It must reach its handler even during a save or migration.
    if transient_storage_control(&method, &path) || deferred_document_preparation(&method, &path) {
        return next.run(request).await;
    }
    let storage_action = matches!(
        path.as_str(),
        "/api/storage/verify"
            | "/storage/verify"
            | "/api/storage/retry"
            | "/storage/retry"
            | "/api/storage/takeover"
            | "/storage/takeover"
            | "/api/storage/change"
            | "/storage/change"
            | "/api/storage/icloud"
            | "/storage/icloud"
            | "/api/storage/local"
            | "/storage/local"
            | "/api/storage/reveal"
            | "/storage/reveal"
            | "/api/storage/discovered/keep"
            | "/storage/discovered/keep"
            | "/api/storage/discovered/use"
            | "/storage/discovered/use"
            | "/api/storage/replace"
            | "/storage/replace"
            | "/api/storage/request/dismiss"
            | "/storage/request/dismiss"
    ) || storage_copy_restore(&path)
        || vault_restore_request(&path);
    let mutating = matches!(
        method,
        axum::http::Method::POST
            | axum::http::Method::PUT
            | axum::http::Method::PATCH
            | axum::http::Method::DELETE
    ) && !storage_action;
    let _mutation = if mutating {
        match handle.as_ref() {
            Some(handle) => Some(handle.lock_mutation().await),
            None => None,
        }
    } else {
        None
    };
    // DET-PAP-364: once a library change is recorded, admission is closed
    // until the relaunched server opens the new library.
    if mutating && handle.as_ref().is_some_and(|handle| handle.relaunching()) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": "library_switching", "message": "Papyrus is switching libraries."})),
        ).into_response();
    }
    let library = match handle.as_ref().map(|handle| handle.active()) {
        Some(Ok(library)) => library,
        Some(Err(error)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": error})),
            )
                .into_response()
        }
        None => None,
    };
    // REQ-PAP-294 / DET-PAP-291: admission rereads HEAD. Another device's
    // newer HEAD refuses the edit and relaunches onto the newest library; an
    // expired foreign lease is taken over under its delivery guard.
    if mutating {
        if let (Some(handle), Some(protected)) = (handle.as_ref(), library.clone()) {
            match tokio::task::spawn_blocking(move || protected.admit_mutation()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return storage_failure(handle, error),
                Err(error) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({"error": error.to_string()})),
                    )
                        .into_response()
                }
            }
        }
    }
    if mutating
        && library
            .as_ref()
            .is_some_and(|protected| !protected.permits_mutation())
    {
        let unavailable = library
            .as_ref()
            .is_some_and(|protected| protected.status().state == "unavailable");
        let message = if unavailable {
            "This library is read-only because its protected location is unavailable. Open Storage and recovery and Retry before saving."
        } else {
            "This library is read-only because another Mac is writing. Review Storage and recovery before taking over."
        };
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({"error": message})),
        )
            .into_response();
    }
    let checkpoint = if mutating {
        match library
            .as_ref()
            .map(|l| l.mutation_checkpoint())
            .transpose()
        {
            Ok(value) => value,
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({"error":error})),
                )
                    .into_response()
            }
        }
    } else {
        None
    };
    let (response, recorded_failure) = RECORDED_FAILURE
        .scope(std::cell::Cell::new(false), async {
            let response = next.run(request).await;
            (response, RECORDED_FAILURE.with(|recorded| recorded.get()))
        })
        .await;
    if !mutating {
        return response;
    }
    // Issue #1575: a failure the handler durably recorded is finished work
    // and is published like a success; anything else keeps the refusal.
    if !response.status().is_success() && !recorded_failure {
        if let (Some(library), Some(checkpoint)) = (library, checkpoint) {
            match tokio::task::spawn_blocking(move ||library.refuse_failed_mutation(checkpoint)).await {
                Ok(Ok(()))=>(),other=>return (StatusCode::INTERNAL_SERVER_ERROR,Json(serde_json::json!({"error":format!("failed library request needs recovery: {other:?}")}))).into_response(),
            }
        }
        return response;
    }
    let library = match handle.as_ref().map(|handle| handle.active()) {
        Some(Ok(library)) => library,
        Some(Err(error)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": error})),
            )
                .into_response()
        }
        None => None,
    };
    let Some(library) = library else {
        return response;
    };
    match tokio::task::spawn_blocking(move || library.commit()).await {
        Ok(Ok(())) => response,
        Ok(Err(error)) if error.starts_with(crate::protected_library::LIBRARY_MOVED_ON_PREFIX) => {
            match handle.as_ref() {
                Some(handle) => storage_failure(handle, error),
                None => (
                    StatusCode::CONFLICT,
                    Json(serde_json::json!({"error": error})),
                )
                    .into_response(),
            }
        }
        Ok(Err(error)) => {
            if let Some(message) =
                error.strip_prefix(crate::protected_library::INTEGRITY_REPAIRED_PREFIX)
            {
                (StatusCode::CONFLICT,Json(serde_json::json!({"error":"library_integrity_repaired","message":message.trim()}))).into_response()
            } else {
                (
            StatusCode::INSUFFICIENT_STORAGE,
            Json(serde_json::json!({
                "error": format!("Papyrus could not protect this change, so it restored the last verified library: {error}")
            })),
        ).into_response()
            }
        }
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("protected save stopped: {error}")})),
        )
            .into_response(),
    }
}

// REQ-PAP-346: preparation owns its short write/publication transaction after
// inference. Its provider wait must not hold the application mutation gate.
fn deferred_document_preparation(method: &axum::http::Method, path: &str) -> bool {
    let parts: Vec<_> = path
        .strip_prefix("/api")
        .unwrap_or(path)
        .split('/')
        .collect();
    method == axum::http::Method::POST
        && parts.len() == 5
        && parts[1] == "documents"
        && crate::store::valid_id(parts[2])
        && parts[3] == "openai-insight"
        && parts[4] == "prepare"
}

fn storage_copy_restore(path: &str) -> bool {
    let parts: Vec<_> = path
        .strip_prefix("/api")
        .unwrap_or(path)
        .split('/')
        .collect();
    parts.len() == 5 && parts[1] == "storage" && parts[2] == "copies" && parts[4] == "restore"
}

// Issue #1461: restoring from the Vault records a library change and takes
// the mutation gate itself, like restoring a library copy; holding the gate
// here as well would make the request wait for itself.
fn vault_restore_request(path: &str) -> bool {
    path.strip_prefix("/api").unwrap_or(path) == "/vault/restore"
}

fn transient_storage_control(method: &axum::http::Method, path: &str) -> bool {
    let trimmed = path.strip_prefix("/api").unwrap_or(path);
    if method == axum::http::Method::DELETE && trimmed == "/companion/pair" {
        return true;
    }
    if method != axum::http::Method::POST {
        return false;
    }
    let parts: Vec<_> = trimmed.split('/').collect();
    match parts.as_slice() {
        [
            "",
            "documents",
            doc_id,
            "canvas-inspections" | "canvas-screenshots" | "tool-loop-continuations" | "user-questions",
            req_id,
        ] => crate::store::valid_id(doc_id) && !req_id.is_empty(),
        [
            "",
            "design-workspaces",
            workspace_id,
            "user-questions",
            req_id,
        ] => crate::store::valid_id(workspace_id) && !req_id.is_empty(),
        [
            "",
            "library",
            "workspaces",
            workspace_id,
            "user-questions",
            req_id,
        ] => crate::store::valid_id(workspace_id) && !req_id.is_empty(),
        ["", "document-screenshot-hosts", host_id] => !host_id.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod proportional_storage_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[test]
    fn ut_pap_628_control_routes() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: granting a blanket companion or DELETE exemption skips durable device revocation,
        // or wrapping pure in-memory inspection callbacks in publish_mutation blocks or refuses them under a held gate.
        for prefix in ["", "/api"] {
            for (method, path, expected) in [
                ("DELETE", "/companion/pair", true),
                ("POST", "/documents/doc-1/canvas-inspections/req-1", true),
                ("POST", "/documents/doc-1/canvas-screenshots/req-1", true),
                ("POST", "/documents/doc-1/tool-loop-continuations/req-1", true),
                ("POST", "/documents/doc-1/user-questions/req-1", true),
                ("POST", "/design-workspaces/ws-1/user-questions/req-1", true),
                ("POST", "/library/workspaces/ws-1/user-questions/req-1", true),
                ("POST", "/document-screenshot-hosts/host-1", true),
                ("POST", "/companion/pair", false),
                ("DELETE", "/companion/devices/phone", false),
                ("PUT", "/documents/doc/sources/source/context", false),
                ("POST", "/storage/verify", false),
                ("DELETE", "/unknown", false),
                ("DELETE", "/companion/pair/extra", false),
                ("GET", "/companion/pair", false),
                ("GET", "/documents/doc-1/canvas-inspections/req-1", false),
                ("POST", "/documents/doc-1/canvas-inspections", false),
                ("POST", "/documents/doc-1/canvas-inspections/", false),
                ("POST", "/documents/doc-1/canvas-inspections/req-1/extra", false),
                ("POST", "/documents/bad..id/canvas-inspections/req-1", false),
                ("POST", "/documents/doc-1/chat", false),
                ("POST", "/documents/doc-1/model-upload-consents/req-1", false),
                ("POST", "/documents/doc-1/website-browser-consents/req-1", false),
                ("POST", "/documents/doc-1/source-consents/req-1", false),
            ] {
                assert_eq!(
                    transient_storage_control(&method.parse().unwrap(), &format!("{prefix}{path}")),
                    expected,
                    "{method} {prefix}{path}"
                );
            }
        }
    }

    #[tokio::test]
    async fn it_pap_258_canvas_callbacks_bypass_publication() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: pure in-memory mid-turn canvas/continuation callbacks wait on or get refused by publish_mutation while a save gate is held.
        let root = tempfile::tempdir().unwrap();
        let handle = Arc::new(crate::protected_library::ProtectedLibraryHandle::new(
            &root.path().join("data"),
            root.path(),
            None,
        ));
        let gate = handle.lock_mutation().await;
        let token = Arc::new(crate::security::SessionToken::generate());
        let authorization = format!("Bearer {}", token.as_str());
        let router = Router::new()
            .route(
                "/api/documents/{id}/canvas-inspections/{request_id}",
                axum::routing::post(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/api/documents/{id}/canvas-screenshots/{request_id}",
                axum::routing::post(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/api/documents/{id}/tool-loop-continuations/{request_id}",
                axum::routing::post(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/api/document-screenshot-hosts/{host_id}",
                axum::routing::post(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/api/durable",
                axum::routing::post(|| async { StatusCode::NO_CONTENT }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Some(handle.clone()),
                publish_mutation,
            ))
            .layer(axum::middleware::from_fn_with_state(
                token,
                crate::security::require_token,
            ));
        for uri in [
            "/api/documents/doc-1/canvas-inspections/req-1",
            "/api/documents/doc-1/canvas-screenshots/req-1",
            "/api/documents/doc-1/tool-loop-continuations/req-1",
            "/api/document-screenshot-hosts/host-1",
        ] {
            let unauth = Request::builder()
                .method("POST")
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                router.clone().oneshot(unauth).await.unwrap().status(),
                StatusCode::UNAUTHORIZED,
                "callback {uri} must still require auth"
            );
            let auth_req = Request::builder()
                .method("POST")
                .uri(uri)
                .header("Authorization", &authorization)
                .body(Body::empty())
                .unwrap();
            let completed = tokio::time::timeout(
                std::time::Duration::from_millis(100),
                router.clone().oneshot(auth_req),
            )
            .await;
            assert!(
                completed.is_ok(),
                "mid-turn callback {uri} waited for the durable mutation gate"
            );
            assert_eq!(completed.unwrap().unwrap().status(), StatusCode::NO_CONTENT);
        }
        let durable_req = Request::builder()
            .method("POST")
            .uri("/api/durable")
            .header("Authorization", &authorization)
            .body(Body::empty())
            .unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                router.clone().oneshot(durable_req),
            )
            .await
            .is_err(),
            "durable routes must still serialize"
        );
        drop(gate);
        let durable_req = Request::builder()
            .method("POST")
            .uri("/api/durable")
            .header("Authorization", &authorization)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            router.oneshot(durable_req).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert!(!root.path().join(".protected-library.json").exists());
    }

    #[tokio::test]
    async fn it_pap_258_pairing_cancel_bypasses_publication() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: cancellation queues behind a durable save and Settings cannot close.
        let root = tempfile::tempdir().unwrap();
        let handle = Arc::new(crate::protected_library::ProtectedLibraryHandle::new(
            &root.path().join("data"),
            root.path(),
            None,
        ));
        let gate = handle.lock_mutation().await;
        let token = Arc::new(crate::security::SessionToken::generate());
        let authorization = format!("Bearer {}", token.as_str());
        let router = Router::new()
            .route(
                "/api/companion/pair",
                axum::routing::delete(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/api/durable",
                axum::routing::post(|| async { StatusCode::NO_CONTENT }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Some(handle.clone()),
                publish_mutation,
            ))
            .layer(axum::middleware::from_fn_with_state(
                token,
                crate::security::require_token,
            ));
        let request = Request::builder()
            .method("DELETE")
            .uri("/api/companion/pair")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            router.clone().oneshot(request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let request = Request::builder()
            .method("DELETE")
            .uri("/api/companion/pair")
            .header("Authorization", &authorization)
            .body(Body::empty())
            .unwrap();
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            router.clone().oneshot(request),
        )
        .await;
        assert!(
            cancelled.is_ok(),
            "transient cancellation waited for the durable mutation gate"
        );
        assert_eq!(cancelled.unwrap().unwrap().status(), StatusCode::NO_CONTENT);
        let request = Request::builder()
            .method("POST")
            .uri("/api/durable")
            .header("Authorization", &authorization)
            .body(Body::empty())
            .unwrap();
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                router.clone().oneshot(request)
            )
            .await
            .is_err(),
            "durable routes must still serialize"
        );
        drop(gate);
        let request = Request::builder()
            .method("POST")
            .uri("/api/durable")
            .header("Authorization", &authorization)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            router.oneshot(request).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert!(!root.path().join(".protected-library.json").exists());
    }

    #[tokio::test]
    async fn it_pap_319_restoring_from_the_vault_does_not_wait_for_its_own_gate() {
        // CONFORMANCE: REQ-PAP-374 / IT-PAP-319
        // COUNTEREXAMPLE: the Vault restore route is admitted under the mutation gate and then waits for that same gate, so Restore never answers.
        let root = tempfile::tempdir().unwrap();
        let handle = Arc::new(crate::protected_library::ProtectedLibraryHandle::new(
            &root.path().join("data"),
            root.path(),
            None,
        ));
        let token = Arc::new(crate::security::SessionToken::generate());
        let authorization = format!("Bearer {}", token.as_str());
        let inner = handle.clone();
        let router = Router::new()
            .route(
                "/api/vault/restore",
                axum::routing::post(move || {
                    let inner = inner.clone();
                    async move {
                        let _gate = inner.lock_mutation().await;
                        StatusCode::ACCEPTED
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Some(handle.clone()),
                publish_mutation,
            ))
            .layer(axum::middleware::from_fn_with_state(
                token,
                crate::security::require_token,
            ));
        let request = Request::builder()
            .method("POST")
            .uri("/api/vault/restore")
            .header("Authorization", &authorization)
            .body(Body::empty())
            .unwrap();
        let answered =
            tokio::time::timeout(std::time::Duration::from_secs(2), router.oneshot(request)).await;
        assert!(
            answered.is_ok(),
            "the Vault restore waited for the gate its own request holds"
        );
        assert_eq!(answered.unwrap().unwrap().status(), StatusCode::ACCEPTED);
        for (path, expected) in [
            ("/api/vault/restore", true),
            ("/vault/restore", true),
            ("/api/vault/backup", false),
            ("/api/vault/restore/x", false),
        ] {
            assert_eq!(vault_restore_request(path), expected, "{path}");
        }
    }
}
