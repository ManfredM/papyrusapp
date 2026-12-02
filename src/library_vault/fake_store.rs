//! An in-process fake Papyrus Store answering the `/v1` contract over real
//! HTTP on a loopback port (UT-PAP-886, UT-PAP-888, UT-PAP-889). It proves
//! the app's client logic only; the real Store is proved by store/tests and
//! the system tests against the deployed preview Store.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Default)]
pub struct Vault {
    pub fingerprint: String,
    pub access_public_key: String,
    pub wrapped_key: String,
    pub quota: u64,
    pub writer: String,
    pub chunks: BTreeMap<String, Vec<u8>>,
    /// (generation id, created, manifest, chunk list), oldest first.
    pub generations: Vec<(String, u64, Vec<u8>, Vec<String>)>,
    pub deleted: bool,
}

#[derive(Default)]
pub struct FakeState {
    pub origin: String,
    pub challenges: HashMap<String, (String, String, bool)>,
    pub tokens: HashMap<String, (String, bool)>,
    pub access: HashMap<String, u64>,
    pub vaults: BTreeMap<String, Vault>,
    /// session digest → (account, kind, device digest)
    pub sessions: HashMap<String, (String, String, String)>,
    pub nonces: HashMap<String, (String, bool)>,
    pub chunk_puts: Vec<String>,
    pub commits: usize,
    /// Answer this many next requests with `503 storage_unavailable`.
    pub fail_next: usize,
    pub now_ms: u64,
    /// The `x-papyrus-test-key` header of every connect challenge.
    pub test_keys: Vec<Option<String>>,
    /// Answer this many next requests with `429 too_many_requests`.
    pub limit_next: usize,
    // Issue #1697: the Store's catalogue (DET-PAP-420).
    pub publishers: std::collections::HashSet<String>,
    pub owners: std::collections::HashSet<String>,
    pub items: BTreeMap<String, FakeItem>,
    /// Staged uploads queued via `PUT /v1/store/uploads` keyed by `(fingerprint, upload_id)`.
    pub uploads: HashMap<(String, String), Vec<u8>>,
    /// Each offer's parts, as received: (meta, artifact, picture).
    pub offers: Vec<(Value, Vec<u8>, Vec<u8>)>,
    /// The get codes issued, and the gets answered.
    pub get_codes: HashMap<String, (String, String)>,
    pub gets: Vec<(String, String)>,
}

/// One offer at the fake Store (issue #1697).
#[derive(Clone, Default)]
pub struct FakeItem {
    pub fingerprint: String,
    pub state: String,
    pub reason: String,
    pub artifact: Vec<u8>,
    pub picture: Vec<u8>,
    pub public: Value,
}

impl FakeState {
    pub fn stored_bytes(vault: &Vault) -> u64 {
        vault.chunks.values().map(|c| c.len() as u64).sum::<u64>()
            + vault
                .generations
                .iter()
                .map(|g| g.2.len() as u64)
                .sum::<u64>()
    }
}

pub type Shared = Arc<Mutex<FakeState>>;

pub struct FakeStore {
    pub origin: String,
    pub state: Shared,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeStore {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl FakeStore {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a loopback port");
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let state: Shared = Arc::new(Mutex::new(FakeState {
            origin: origin.clone(),
            now_ms: 1_762_430_400_000,
            ..Default::default()
        }));
        let router = Router::new()
            .route("/v1/connect/challenge", post(challenge))
            .route("/v1/connect/complete", post(complete))
            .route("/v1/connect", any(revoke))
            .route("/v1/vaults", post(create))
            .route("/v1/vaults/session", post(session))
            .route("/v1/vaults/restore/challenge", post(restore_challenge))
            .route("/v1/vaults/{account}", any(ledger_root))
            .route("/v1/vaults/{account}/{*rest}", any(ledger))
            .route("/v1/store/me", axum::routing::get(store_me))
            .route("/v1/store/uploads", axum::routing::put(store_stage_upload))
            .route("/v1/store/items", post(store_offer))
            .route("/v1/store/catalogue", axum::routing::get(store_catalogue))
            .route("/v1/store/mine", axum::routing::get(store_mine))
            .route("/v1/store/review", axum::routing::get(store_review))
            .route("/v1/store/items/{id}", any(store_item))
            .route(
                "/v1/store/items/{id}/picture",
                axum::routing::get(store_picture),
            )
            .route("/v1/store/items/{id}/get/code", post(store_get_code))
            .route("/v1/store/items/{id}/get", post(store_get))
            .route("/v1/store/items/{id}/take-down", post(store_take_down))
            .route(
                "/v1/store/review/{id}/artifact",
                axum::routing::get(store_review_artifact),
            )
            .route("/v1/store/review/{id}", post(store_decide))
            .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            origin,
            state,
            server,
        }
    }

    /// Let an identity offer documents (issue #1697).
    pub fn allow_publisher(&self, fingerprint: &str) {
        self.state
            .lock()
            .unwrap()
            .publishers
            .insert(fingerprint.into());
    }

    /// Name an identity the Store's owner (issue #1697).
    pub fn set_owner(&self, fingerprint: &str) {
        self.state.lock().unwrap().owners.insert(fingerprint.into());
    }

    pub fn allow(&self, fingerprint: &str, quota: u64) {
        self.state
            .lock()
            .unwrap()
            .access
            .insert(fingerprint.into(), quota);
    }
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": code, "message": code}))).into_response()
}

fn digest(text: &str) -> String {
    crate::library_vault::chunks::hex(&Sha256::digest(text.as_bytes()))
}

fn random() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).unwrap();
    URL_SAFE_NO_PAD.encode(bytes)
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::to_string)
}

fn injected(state: &mut FakeState) -> Option<Response> {
    if state.fail_next > 0 {
        state.fail_next -= 1;
        return Some(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "storage_unavailable",
        ));
    }
    if state.limit_next > 0 {
        state.limit_next -= 1;
        return Some(error(StatusCode::TOO_MANY_REQUESTS, "too_many_requests"));
    }
    None
}

async fn challenge(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    s.test_keys.push(
        headers
            .get(crate::store_client::TEST_KEY_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string),
    );
    if let Some(r) = injected(&mut s) {
        return r;
    }
    let fingerprint = body["fingerprint"].as_str().unwrap_or_default().to_string();
    // Early access is checked at connect (DET-PAP-369); publishers and the
    // owner are admitted too (issue #1697).
    if !s.access.contains_key(&fingerprint)
        && !s.publishers.contains(&fingerprint)
        && !s.owners.contains(&fingerprint)
    {
        return error(StatusCode::FORBIDDEN, "vault_not_open");
    }
    let id = random()[..22].to_string();
    let code = random()[..22].to_string();
    s.challenges
        .insert(id.clone(), (fingerprint, code.clone(), false));
    Json(json!({"challenge_id": id, "code": code, "expires_ms": s.now_ms + 300_000}))
        .into_response()
}

async fn complete(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let mut s = state.lock().unwrap();
    let id = body["challenge_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let fingerprint = body["fingerprint"].as_str().unwrap_or_default().to_string();
    let Some(entry) = s.challenges.get_mut(&id) else {
        return error(StatusCode::GONE, "challenge_expired");
    };
    if entry.2 || entry.0 != fingerprint {
        return error(StatusCode::GONE, "challenge_expired");
    }
    entry.2 = true;
    let code = entry.1.clone();
    let public = URL_SAFE_NO_PAD
        .decode(body["public_key"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let signature = URL_SAFE_NO_PAD
        .decode(body["signature"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let Ok(public) = <[u8; 32]>::try_from(public.as_slice()) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if crate::library_vault::chunks::hex(&public) != fingerprint {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Ok(signature) = <[u8; 64]>::try_from(signature.as_slice()) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let message = crate::store_client::connect_message(&s.origin, &fingerprint, &id, &code);
    let verified = VerifyingKey::from_bytes(&public)
        .map(|key| {
            key.verify(message.as_bytes(), &Signature::from_bytes(&signature))
                .is_ok()
        })
        .unwrap_or(false);
    if !verified {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let token = random();
    s.tokens.insert(digest(&token), (fingerprint, false));
    Json(json!({"token": token})).into_response()
}

async fn revoke(State(state): State<Shared>, method: Method, headers: HeaderMap) -> Response {
    if method != Method::DELETE {
        return error(StatusCode::NOT_FOUND, "not_found");
    }
    let mut s = state.lock().unwrap();
    let Some(token) = bearer(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let device = digest(&token);
    match s.tokens.get_mut(&device) {
        Some(entry) if !entry.1 => entry.1 = true,
        _ => return error(StatusCode::UNAUTHORIZED, "unauthorized"),
    }
    s.sessions.retain(|_, session| session.2 != device);
    Json(json!({"revoked": true})).into_response()
}

fn device(s: &FakeState, headers: &HeaderMap) -> Option<(String, String)> {
    let token = bearer(headers)?;
    let device = digest(&token);
    let (fingerprint, revoked) = s.tokens.get(&device)?;
    (!revoked).then(|| (device, fingerprint.clone()))
}

async fn create(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    if let Some(r) = injected(&mut s) {
        return r;
    }
    let Some((device, fingerprint)) = device(&s, &headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let Some(quota) = s.access.get(&fingerprint).copied() else {
        return error(StatusCode::FORBIDDEN, "vault_not_open");
    };
    if s.vaults
        .values()
        .any(|v| v.fingerprint == fingerprint && !v.deleted)
    {
        return error(StatusCode::CONFLICT, "vault_exists");
    }
    let account = body["account_id"].as_str().unwrap_or_default().to_string();
    if account.len() != 22 || s.vaults.contains_key(&account) {
        return error(StatusCode::CONFLICT, "vault_exists");
    }
    s.vaults.insert(
        account.clone(),
        Vault {
            fingerprint,
            access_public_key: body["access_public_key"]
                .as_str()
                .unwrap_or_default()
                .into(),
            wrapped_key: body["wrapped_key"].as_str().unwrap_or_default().into(),
            quota,
            writer: device,
            ..Default::default()
        },
    );
    Json(json!({"account_id": account, "quota_bytes": quota})).into_response()
}

async fn session(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let mut s = state.lock().unwrap();
    if let Some(r) = injected(&mut s) {
        return r;
    }
    let Some((device, fingerprint)) = device(&s, &headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let Some((account, vault)) = s
        .vaults
        .iter()
        .find(|(_, v)| v.fingerprint == fingerprint && !v.deleted)
    else {
        return error(StatusCode::NOT_FOUND, "vault_missing");
    };
    let account = account.clone();
    let writer = vault.writer == device;
    let token = random();
    let expires = s.now_ms + 1_800_000;
    s.sessions.insert(
        digest(&token),
        (
            account.clone(),
            if writer { "write" } else { "read" }.into(),
            device,
        ),
    );
    Json(json!({"account_id": account, "session": token, "expires_ms": expires, "writer": writer}))
        .into_response()
}

async fn restore_challenge(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let mut s = state.lock().unwrap();
    let key = body["access_public_key"].as_str().unwrap_or_default();
    let Some(account) = s
        .vaults
        .iter()
        .find(|(_, v)| v.access_public_key == key && !v.deleted)
        .map(|(a, _)| a.clone())
    else {
        return error(StatusCode::NOT_FOUND, "vault_missing");
    };
    let nonce = random();
    s.nonces.insert(nonce.clone(), (account.clone(), false));
    Json(json!({"account_id": account, "nonce": nonce})).into_response()
}

async fn ledger_root(
    state: State<Shared>,
    Path(account): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    ledger(state, Path((account, String::new())), method, headers, body).await
}

async fn ledger(
    State(state): State<Shared>,
    Path((account, rest)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut s = state.lock().unwrap();
    if let Some(r) = injected(&mut s) {
        return r;
    }
    if method == Method::GET && rest == "deletion" {
        let Some((_device, fingerprint)) = device(&s, &headers) else {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        if let Some(vault) = s.vaults.get(&account) {
            if !vault.deleted && vault.fingerprint != fingerprint {
                return error(StatusCode::UNAUTHORIZED, "unauthorized");
            }
        }
        let exists = s.vaults.get(&account).is_some_and(|v| !v.deleted);
        return Json(json!({"removing": false, "exists": exists, "objects_left": 0}))
            .into_response();
    }
    if method == Method::POST && rest == "restore/complete" {
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let nonce = body["nonce"].as_str().unwrap_or_default().to_string();
        let Some(entry) = s.nonces.get_mut(&nonce) else {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        if entry.1 || entry.0 != account {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        entry.1 = true;
        let Some(vault) = s.vaults.get(&account) else {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        let public = URL_SAFE_NO_PAD
            .decode(&vault.access_public_key)
            .unwrap_or_default();
        let signature = URL_SAFE_NO_PAD
            .decode(body["signature"].as_str().unwrap_or_default())
            .unwrap_or_default();
        let message = format!("papyrus-vault-restore-v1\n{account}\n{nonce}");
        let ok = <[u8; 32]>::try_from(public.as_slice())
            .ok()
            .and_then(|p| VerifyingKey::from_bytes(&p).ok())
            .zip(<[u8; 64]>::try_from(signature.as_slice()).ok())
            .is_some_and(|(key, sig)| {
                key.verify(message.as_bytes(), &Signature::from_bytes(&sig))
                    .is_ok()
            });
        if !ok {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        let token = random();
        s.sessions
            .insert(digest(&token), (account, "restore".into(), String::new()));
        return Json(json!({"session": token, "expires_ms": s.now_ms + 1_800_000})).into_response();
    }
    let Some(token) = bearer(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let Some((session_account, kind, session_device)) = s.sessions.get(&digest(&token)).cloned()
    else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if session_account != account || s.vaults.get(&account).is_none_or(|v| v.deleted) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let writes = matches!((method.as_str(), rest.as_str()), ("PUT", r) if r.starts_with("chunks/") || r == "recovery")
        || (method == Method::POST && matches!(rest.as_str(), "generations" | "chunks/missing"));
    if writes {
        if kind == "restore" {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        if s.vaults[&account].writer != session_device {
            return error(StatusCode::CONFLICT, "vault_kept_elsewhere");
        }
    }
    let reads = method == Method::GET
        && (rest == "key" || rest == "manifest/latest" || rest.starts_with("chunks/"));
    if kind == "restore" && !reads {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let now = s.now_ms;
    match (method.as_str(), rest.as_str()) {
        ("GET", "") => {
            let vault = &s.vaults[&account];
            let generations: Vec<Value> = vault.generations.iter().rev()
                .map(|(id, created, _, list)| json!({"generation_id": id, "created_ms": created, "chunk_count": list.len()}))
                .collect();
            Json(json!({"quota_bytes": vault.quota, "stored_bytes": FakeState::stored_bytes(vault), "writer": vault.writer == session_device, "generations": generations})).into_response()
        }
        ("POST", "writer") => {
            s.vaults.get_mut(&account).unwrap().writer = session_device.clone();
            Json(json!({"writer": true})).into_response()
        }
        ("PUT", "recovery") => {
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let vault = s.vaults.get_mut(&account).unwrap();
            vault.access_public_key = body["access_public_key"].as_str().unwrap_or_default().into();
            vault.wrapped_key = body["wrapped_key"].as_str().unwrap_or_default().into();
            Json(json!({"changed": true})).into_response()
        }
        ("POST", "chunks/missing") => {
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let vault = &s.vaults[&account];
            let missing: Vec<Value> = body["ids"].as_array().cloned().unwrap_or_default().into_iter()
                .filter(|id| !vault.chunks.contains_key(id.as_str().unwrap_or_default()))
                .collect();
            Json(json!({"missing": missing})).into_response()
        }
        ("PUT", r) if r.starts_with("chunks/") => {
            let id = r.trim_start_matches("chunks/").to_string();
            let vault = s.vaults.get_mut(&account).unwrap();
            if vault.chunks.contains_key(&id) {
                return Json(json!({"stored": false})).into_response();
            }
            if FakeState::stored_bytes(vault) + body.len() as u64 > vault.quota {
                return error(StatusCode::INSUFFICIENT_STORAGE, "vault_full");
            }
            vault.chunks.insert(id.clone(), body.to_vec());
            s.chunk_puts.push(id);
            Json(json!({"stored": true})).into_response()
        }
        ("GET", r) if r.starts_with("chunks/") => {
            let id = r.trim_start_matches("chunks/");
            match s.vaults[&account].chunks.get(id) {
                Some(bytes) => bytes.clone().into_response(),
                None => error(StatusCode::NOT_FOUND, "not_found"),
            }
        }
        ("POST", "generations") => {
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let generation = body["generation_id"].as_str().unwrap_or_default().to_string();
            let manifest = URL_SAFE_NO_PAD.decode(body["manifest"].as_str().unwrap_or_default()).unwrap_or_default();
            let list: Vec<String> = body["chunk_ids"].as_array().cloned().unwrap_or_default().into_iter()
                .filter_map(|v| v.as_str().map(str::to_string)).collect();
            let vault = s.vaults.get_mut(&account).unwrap();
            if list.iter().any(|id| !vault.chunks.contains_key(id)) {
                return error(StatusCode::CONFLICT, "vault_incomplete");
            }
            if FakeState::stored_bytes(vault) + manifest.len() as u64 > vault.quota {
                return error(StatusCode::INSUFFICIENT_STORAGE, "vault_full");
            }
            vault.generations.push((generation.clone(), now, manifest, list));
            while vault.generations.len() > 10 {
                vault.generations.remove(0);
            }
            let listed: std::collections::HashSet<String> = vault.generations.iter().flat_map(|g| g.3.iter().cloned()).collect();
            vault.chunks.retain(|id, _| listed.contains(id));
            s.commits += 1;
            Json(json!({"generation_id": generation, "rows_written": 0, "released": 0})).into_response()
        }
        ("GET", "key") => Json(json!({"wrapped_key": s.vaults[&account].wrapped_key})).into_response(),
        ("GET", "manifest/latest") => match s.vaults[&account].generations.last() {
            Some((id, created, manifest, _)) => Json(json!({"generation_id": id, "created_ms": created, "manifest": URL_SAFE_NO_PAD.encode(manifest)})).into_response(),
            None => error(StatusCode::NOT_FOUND, "not_found"),
        },
        ("DELETE", "") => {
            s.vaults.get_mut(&account).unwrap().deleted = true;
            s.sessions.retain(|_, session| session.0 != account);
            Json(json!({"removing": true})).into_response()
        }
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

// ---- the Store's catalogue (issue #1697) --------------------------------------
// A scripted stand-in for DET-PAP-420: it keeps states and checks tokens and
// the signed Get, and leaves the verifier and the order of checks to the
// Worker's own tests (store/tests).

fn bearer_fingerprint(s: &FakeState, headers: &HeaderMap) -> Option<String> {
    let token = headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let (fingerprint, revoked) = s.tokens.get(&digest(token))?;
    (!revoked).then(|| fingerprint.clone())
}

async fn store_me(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let s = state.lock().unwrap();
    let Some(fingerprint) = bearer_fingerprint(&s, &headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    Json(json!({"fingerprint": fingerprint, "publisher": s.publishers.contains(&fingerprint), "owner": s.owners.contains(&fingerprint)})).into_response()
}

async fn store_stage_upload(
    State(state): State<Shared>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let fingerprint = {
        let s = state.lock().unwrap();
        match bearer_fingerprint(&s, &headers) {
            Some(fingerprint) if s.publishers.contains(&fingerprint) => fingerprint,
            Some(_) => return error(StatusCode::FORBIDDEN, "not_publisher"),
            None => return error(StatusCode::UNAUTHORIZED, "unauthorized"),
        }
    };
    if body.is_empty() {
        return error(StatusCode::BAD_REQUEST, "bad_request");
    }
    let id = random()[..22].to_string();
    let len = body.len();
    state
        .lock()
        .unwrap()
        .uploads
        .insert((fingerprint, id.clone()), body.to_vec());
    (
        StatusCode::CREATED,
        Json(json!({"upload_id": id, "size_bytes": len})),
    )
        .into_response()
}

async fn store_offer(
    State(state): State<Shared>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    use axum::extract::FromRequest;
    use base64::engine::general_purpose::STANDARD;

    let fingerprint = {
        let s = state.lock().unwrap();
        match bearer_fingerprint(&s, &headers) {
            Some(fingerprint) if s.publishers.contains(&fingerprint) => fingerprint,
            Some(_) => return error(StatusCode::FORBIDDEN, "not_publisher"),
            None => return error(StatusCode::UNAUTHORIZED, "unauthorized"),
        }
    };
    let is_json = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("application/json"));
    let (meta, artifact, picture) = if is_json {
        let Ok(body) = axum::body::to_bytes(request.into_body(), 4 * 1024 * 1024).await else {
            return error(StatusCode::BAD_REQUEST, "bad_request");
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
            return error(StatusCode::BAD_REQUEST, "bad_request");
        };
        let upload_id = parsed["upload_id"].as_str().unwrap_or_default().to_string();
        let staged = state
            .lock()
            .unwrap()
            .uploads
            .remove(&(fingerprint.clone(), upload_id));
        let Some(artifact) = staged else {
            return error(StatusCode::BAD_REQUEST, "bad_request");
        };
        let Ok(picture) = STANDARD.decode(parsed["picture_b64"].as_str().unwrap_or_default())
        else {
            return error(StatusCode::BAD_REQUEST, "bad_request");
        };
        (parsed["meta"].clone(), artifact, picture)
    } else {
        let Ok(mut form) = axum::extract::Multipart::from_request(request, &state).await else {
            return error(StatusCode::BAD_REQUEST, "bad_request");
        };
        let (mut meta, mut artifact, mut picture) = (Value::Null, Vec::new(), Vec::new());
        while let Ok(Some(field)) = form.next_field().await {
            let name = field.name().unwrap_or_default().to_string();
            let bytes = field.bytes().await.unwrap_or_default().to_vec();
            match name.as_str() {
                "meta" => meta = serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                "artifact" => artifact = bytes,
                "picture" => picture = bytes,
                _ => {}
            }
        }
        (meta, artifact, picture)
    };
    let presented = crate::ledger::proof::verify_presented(&artifact);
    let Some(entry) = presented
        .entry
        .filter(|_| presented.verdict == crate::ledger::proof::Verdict::Verified)
    else {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "not_verified");
    };
    let mut s = state.lock().unwrap();
    s.offers
        .push((meta.clone(), artifact.clone(), picture.clone()));
    let id = random()[..22].to_string();
    let public = json!({
        "item_id": id, "title": crate::ledger::proof::title_of(std::str::from_utf8(&artifact).unwrap_or_default()),
        "author_name": meta["author_name"], "author_fingerprint": entry.author, "kind": meta["kind"],
        "summary": meta["summary"], "description": meta["description"], "version_index": entry.display_version(),
        "size_bytes": artifact.len(), "content_hash": entry.content_hash, "listed_ms": s.now_ms,
    });
    s.items.insert(
        id.clone(),
        FakeItem {
            fingerprint,
            state: "in_review".into(),
            reason: String::new(),
            artifact,
            picture,
            public: public.clone(),
        },
    );
    (
        StatusCode::CREATED,
        Json(json!({"item": {"item_id": id, "state": "in_review"}})),
    )
        .into_response()
}

fn listed(s: &FakeState, id: &str) -> Option<FakeItem> {
    s.items
        .get(id)
        .filter(|item| item.state == "listed")
        .cloned()
}

async fn store_catalogue(State(state): State<Shared>) -> Response {
    let s = state.lock().unwrap();
    let items: Vec<Value> = s
        .items
        .values()
        .filter(|item| item.state == "listed")
        .map(|item| item.public.clone())
        .collect();
    Json(json!({"items": items, "next": null})).into_response()
}

async fn store_item(
    State(state): State<Shared>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let mut s = state.lock().unwrap();
    if method == Method::DELETE {
        let Some(fingerprint) = bearer_fingerprint(&s, &headers) else {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        return match s.items.get_mut(&id) {
            Some(item)
                if item.fingerprint == fingerprint
                    && (item.state == "in_review" || item.state == "listed") =>
            {
                item.state = "withdrawn".into();
                Json(json!({"item": {"item_id": id, "state": "withdrawn"}})).into_response()
            }
            _ => error(StatusCode::NOT_FOUND, "not_found"),
        };
    }
    match listed(&s, &id) {
        Some(item) => Json(json!({"item": item.public})).into_response(),
        None => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

async fn store_picture(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let s = state.lock().unwrap();
    if let Some(fingerprint) = bearer_fingerprint(&s, &headers) {
        return match s.items.get(&id) {
            Some(item)
                if item.fingerprint == fingerprint
                    || (s.owners.contains(&fingerprint)
                        && (item.state == "in_review" || item.state == "listed")) =>
            {
                ([("content-type", "image/png")], item.picture.clone()).into_response()
            }
            _ => error(StatusCode::NOT_FOUND, "not_found"),
        };
    }
    match listed(&s, &id) {
        Some(item) => ([("content-type", "image/png")], item.picture).into_response(),
        None => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

async fn store_get_code(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    if listed(&s, &id).is_none() {
        return error(StatusCode::NOT_FOUND, "not_found");
    }
    let code = random();
    let fingerprint = body["fingerprint"].as_str().unwrap_or_default().to_string();
    s.get_codes.insert(code.clone(), (fingerprint, id));
    Json(json!({"code": code, "expires_ms": s.now_ms + 300_000})).into_response()
}

async fn store_get(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    let code = body["code"].as_str().unwrap_or_default().to_string();
    let fingerprint = body["fingerprint"].as_str().unwrap_or_default().to_string();
    if s.get_codes.remove(&code) != Some((fingerprint.clone(), id.clone())) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let public = URL_SAFE_NO_PAD
        .decode(body["public_key"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let signature = URL_SAFE_NO_PAD
        .decode(body["signature"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let (Ok(public), Ok(signature)) = (
        <[u8; 32]>::try_from(public.as_slice()),
        <[u8; 64]>::try_from(signature.as_slice()),
    ) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let message = crate::store_client::get_message(&s.origin, &fingerprint, &id, &code);
    let verified = crate::library_vault::chunks::hex(&public) == fingerprint
        && VerifyingKey::from_bytes(&public).is_ok_and(|key| {
            key.verify(message.as_bytes(), &Signature::from_bytes(&signature))
                .is_ok()
        });
    if !verified {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let Some(item) = listed(&s, &id) else {
        return error(StatusCode::NOT_FOUND, "not_found");
    };
    s.gets.push((fingerprint, id));
    (
        [("content-type", "application/octet-stream")],
        item.artifact,
    )
        .into_response()
}

fn owner_of(s: &FakeState, headers: &HeaderMap) -> Result<String, Box<Response>> {
    match bearer_fingerprint(s, headers) {
        Some(fingerprint) if s.owners.contains(&fingerprint) => Ok(fingerprint),
        Some(_) => Err(Box::new(error(StatusCode::FORBIDDEN, "not_owner"))),
        None => Err(Box::new(error(StatusCode::UNAUTHORIZED, "unauthorized"))),
    }
}

fn paginate_fake(all: Vec<Value>, params: &HashMap<String, String>) -> Json<Value> {
    let limit = params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(100)
        .clamp(1, 100);
    let offset = params
        .get("cursor")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let page: Vec<Value> = all.iter().skip(offset).take(limit).cloned().collect();
    let next = if offset + page.len() < all.len() {
        Some((offset + page.len()).to_string())
    } else {
        None
    };
    Json(json!({"items": page, "next": next}))
}

async fn store_mine(
    State(state): State<Shared>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let s = state.lock().unwrap();
    let Some(fingerprint) = bearer_fingerprint(&s, &headers) else {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let items: Vec<Value> = s
        .items
        .iter()
        .filter(|(_, item)| item.fingerprint == fingerprint)
        .map(|(id, item)| json!({"item_id": id, "state": item.state, "reason": item.reason}))
        .collect();
    paginate_fake(items, &params).into_response()
}

async fn store_review(
    State(state): State<Shared>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let s = state.lock().unwrap();
    if let Err(response) = owner_of(&s, &headers) {
        return *response;
    }
    let items: Vec<Value> = s
        .items
        .iter()
        .filter(|(_, item)| item.state == "in_review")
        .map(|(id, _)| json!({"item_id": id}))
        .collect();
    paginate_fake(items, &params).into_response()
}

async fn store_review_artifact(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let s = state.lock().unwrap();
    if let Err(response) = owner_of(&s, &headers) {
        return *response;
    }
    match s.items.get(&id) {
        Some(item) => (
            [("content-type", "application/octet-stream")],
            item.artifact.clone(),
        )
            .into_response(),
        None => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

async fn store_decide(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    if let Err(response) = owner_of(&s, &headers) {
        return *response;
    }
    let Some(item) = s.items.get_mut(&id) else {
        return error(StatusCode::NOT_FOUND, "not_found");
    };
    if item.state != "in_review" {
        return error(StatusCode::CONFLICT, "not_waiting");
    }
    item.state = if body["decision"] == "approve" {
        "listed"
    } else {
        "declined"
    }
    .into();
    item.reason = body["reason"].as_str().unwrap_or_default().to_string();
    Json(json!({"item": {"item_id": id, "state": item.state, "reason": item.reason}}))
        .into_response()
}

async fn store_take_down(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    if let Err(response) = owner_of(&s, &headers) {
        return *response;
    }
    match s.items.get_mut(&id) {
        Some(item) if item.state == "listed" => {
            item.state = "taken_down".into();
            item.reason = body["reason"].as_str().unwrap_or_default().to_string();
            Json(json!({"item": {"item_id": id, "state": "taken_down"}})).into_response()
        }
        _ => error(StatusCode::CONFLICT, "not_waiting"),
    }
}
