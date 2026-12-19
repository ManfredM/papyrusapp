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
use papyrus_core::vault_crypto::{
    VAULT_RECOVERY_ALG_V2, VAULT_RECOVERY_V2_PK_BYTES, VAULT_RESTORE_V2_CTX,
};
use papyrus_proof::{verify_pq_payload, ProofSuite, ML_DSA_65_PK_BYTES, ML_DSA_65_SIG_BYTES};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Clone, Default)]
pub struct FakeRecord {
    pub revision: String,
    pub kind: String,
    pub bytes: Vec<u8>,
    pub updated_ms: u64,
    pub updated_by: String,
    pub deleted: bool,
}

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
    pub records: BTreeMap<String, FakeRecord>,
    pub deleted: bool,
}

pub struct FakePairing {
    pub pair_id: String,
    pub short_code: String,
    pub claim_digest: String,
    pub requester_public_key: String,
    pub requester_label: String,
    pub account_id: Option<String>,
    pub approver_public_key: Option<String>,
    pub sas_commit: Option<String>,
    pub requester_nonce: Option<String>,
    pub approver_nonce: Option<String>,
    pub encrypted_payload: Option<String>,
    pub device_token: Option<String>,
    pub claimed: bool,
}

#[derive(Default)]
pub struct FakeState {
    pub origin: String,
    pub challenges: HashMap<String, (String, String, bool)>,
    pub tokens: HashMap<String, (String, bool)>,
    pub device_meta: HashMap<String, (String, u64)>,
    pub pairings: HashMap<String, FakePairing>,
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
            + vault
                .records
                .values()
                .filter(|r| !r.deleted)
                .map(|r| r.bytes.len() as u64)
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
            .route("/v1/vaults/pair/start", post(pair_start))
            .route(
                "/v1/vaults/pair/code/{code}",
                axum::routing::get(pair_lookup_code),
            )
            .route("/v1/vaults/pair/sas-commit", post(pair_sas_commit))
            .route("/v1/vaults/pair/sas-reveal", post(pair_sas_reveal))
            .route(
                "/v1/vaults/pair/sas/{pair_id}",
                axum::routing::get(pair_sas_status),
            )
            .route("/v1/vaults/pair/{pair_id}/sas-nonce", post(pair_sas_nonce))
            .route("/v1/vaults/pair/approve", post(pair_approve))
            .route("/v1/vaults/pair/handoff", post(pair_handoff))
            .route("/v1/vaults/pair/{pair_id}", axum::routing::get(pair_claim))
            .route("/v1/vaults/devices", axum::routing::get(list_devices))
            .route(
                "/v1/vaults/devices/{device_id}",
                axum::routing::delete(revoke_device),
            )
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

fn verify_fake_challenge_sig(
    body: &Value,
    fingerprint: &str,
    build_message_v2: impl FnOnce(&str) -> String,
    context_v2: &[u8],
) -> bool {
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
        return false;
    };
    if crate::library_vault::chunks::hex(&public) != fingerprint {
        return false;
    }
    let Ok(ed_pk) = VerifyingKey::from_bytes(&public) else {
        return false;
    };
    let ed_sig = Signature::from_bytes(&signature);
    let alg = body.get("alg").and_then(Value::as_str);
    if alg != Some(VAULT_RECOVERY_ALG_V2) {
        return false;
    }
    let pq_pk_b64 = body["pq_public_key"].as_str().unwrap_or_default();
    let pq_pk = URL_SAFE_NO_PAD.decode(pq_pk_b64).unwrap_or_default();
    let pq_sig = URL_SAFE_NO_PAD
        .decode(body["pq_signature"].as_str().unwrap_or_default())
        .unwrap_or_default();
    if pq_pk.len() != ML_DSA_65_PK_BYTES || pq_sig.len() != ML_DSA_65_SIG_BYTES {
        return false;
    }
    let message = build_message_v2(pq_pk_b64);
    ed_pk.verify(message.as_bytes(), &ed_sig).is_ok()
        && verify_pq_payload(
            ProofSuite::HybridMlDsa65,
            &pq_pk,
            message.as_bytes(),
            context_v2,
            &pq_sig,
        )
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
    let origin = s.origin.clone();
    let verified = verify_fake_challenge_sig(
        &body,
        &fingerprint,
        |pq_pk_b64| {
            crate::store_client::connect_message_v2(&origin, &fingerprint, &id, &code, pq_pk_b64)
        },
        b"papyrus-store-connect-v2",
    );
    if !verified {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let token = random();
    let tok_digest = digest(&token);
    let now_ms = s.now_ms;
    s.tokens.insert(tok_digest.clone(), (fingerprint, false));
    s.device_meta
        .insert(tok_digest, ("Papyrus Desktop".into(), now_ms));
    Json(json!({"token": token})).into_response()
}

#[allow(clippy::result_large_err)]
fn vault_device_owner(
    s: &FakeState,
    headers: &HeaderMap,
) -> Result<(String, String, String), Response> {
    let Some((dev_digest, fp)) = device(s, headers) else {
        return Err(error(StatusCode::UNAUTHORIZED, "unauthorized"));
    };
    let Some(account_id) = s
        .vaults
        .iter()
        .find(|(_, v)| v.fingerprint == fp && !v.deleted)
        .map(|(a, _)| a.clone())
    else {
        return Err(error(StatusCode::NOT_FOUND, "vault_missing"));
    };
    Ok((dev_digest, fp, account_id))
}

async fn pair_start(State(state): State<Shared>, Json(body): Json<Value>) -> Response {
    let mut s = state.lock().unwrap();
    let req_pub = body["requester_public_key"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let label = body["label"]
        .as_str()
        .filter(|l| !l.trim().is_empty())
        .unwrap_or("Browser Web")
        .to_string();
    let pair_id = format!("pair_{}", &digest(&random())[..17]);
    let claim_secret = random();
    let claim_digest = digest(&claim_secret);
    let alpha = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    let n = s.pairings.len();
    let short_code = format!(
        "ABCD-{}{}{}{}",
        alpha[(n >> 15) & 31] as char,
        alpha[(n >> 10) & 31] as char,
        alpha[(n >> 5) & 31] as char,
        alpha[n & 31] as char,
    );
    let expires_ms = s.now_ms + 300_000;
    s.pairings.insert(
        pair_id.clone(),
        FakePairing {
            pair_id: pair_id.clone(),
            short_code: short_code.clone(),
            claim_digest,
            requester_public_key: req_pub,
            requester_label: label,
            account_id: None,
            approver_public_key: None,
            sas_commit: None,
            requester_nonce: None,
            approver_nonce: None,
            encrypted_payload: None,
            device_token: None,
            claimed: false,
        },
    );
    Json(json!({
        "pair_id": pair_id,
        "short_code": short_code,
        "claim_secret": claim_secret,
        "expires_ms": expires_ms,
    }))
    .into_response()
}

async fn pair_lookup_code(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(raw_code): Path<String>,
) -> Response {
    let s = state.lock().unwrap();
    if let Err(resp) = vault_device_owner(&s, &headers) {
        return resp;
    }
    let code = raw_code.trim().to_uppercase();
    let Some(entry) = s.pairings.values().find(|p| p.short_code == code) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    if entry.encrypted_payload.is_some() {
        return error(StatusCode::CONFLICT, "pairing_already_approved");
    }
    Json(json!({
        "pair_id": entry.pair_id,
        "short_code": entry.short_code,
        "requester_public_key": entry.requester_public_key,
        "requester_label": entry.requester_label,
        "expires_ms": s.now_ms + 300_000,
    }))
    .into_response()
}

async fn pair_sas_commit(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    if let Err(resp) = vault_device_owner(&s, &headers) {
        return resp;
    }
    let pair_id = body["pair_id"].as_str().unwrap_or_default().to_string();
    let short_code = body["short_code"]
        .as_str()
        .unwrap_or_default()
        .to_uppercase();
    let approver_pub = body["approver_public_key"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let sas_commit = body["sas_commit"].as_str().unwrap_or_default().to_string();
    let Some(entry) = s.pairings.get_mut(&pair_id) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.short_code != short_code {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    }
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    if entry.encrypted_payload.is_some() || entry.sas_commit.is_some() {
        return error(StatusCode::CONFLICT, "pairing_already_approved");
    }
    entry.approver_public_key = Some(approver_pub);
    entry.sas_commit = Some(sas_commit);
    Json(json!({"committed": true, "pair_id": pair_id, "short_code": short_code})).into_response()
}

async fn pair_sas_nonce(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(pair_id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    let claim_secret = headers
        .get("x-papyrus-pair-claim")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let claim_dig = digest(&claim_secret);
    let Some(entry) = s.pairings.get_mut(&pair_id) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.claim_digest != claim_dig {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    if entry.sas_commit.is_none() || entry.requester_nonce.is_some() {
        return error(StatusCode::BAD_REQUEST, "bad_request");
    }
    entry.requester_nonce = Some(
        body["requester_nonce"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    );
    Json(json!({"accepted": true, "pair_id": pair_id})).into_response()
}

async fn pair_sas_status(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(pair_id): Path<String>,
) -> Response {
    let s = state.lock().unwrap();
    if let Err(resp) = vault_device_owner(&s, &headers) {
        return resp;
    }
    let Some(entry) = s.pairings.get(&pair_id) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    Json(json!({
        "status": if entry.requester_nonce.is_some() { "ready" } else { "awaiting_requester_nonce" },
        "pair_id": entry.pair_id,
        "short_code": entry.short_code,
        "requester_nonce": entry.requester_nonce,
        "approver_nonce": entry.approver_nonce,
        "expires_ms": s.now_ms + 300_000,
    }))
    .into_response()
}

async fn pair_sas_reveal(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    if let Err(resp) = vault_device_owner(&s, &headers) {
        return resp;
    }
    let pair_id = body["pair_id"].as_str().unwrap_or_default().to_string();
    let short_code = body["short_code"]
        .as_str()
        .unwrap_or_default()
        .to_uppercase();
    let approver_nonce = body["approver_nonce"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let Some(entry) = s.pairings.get_mut(&pair_id) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.short_code != short_code
        || entry.sas_commit.is_none()
        || entry.requester_nonce.is_none()
    {
        return error(StatusCode::BAD_REQUEST, "bad_request");
    }
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    entry.approver_nonce = Some(approver_nonce);
    Json(json!({"revealed": true, "pair_id": pair_id})).into_response()
}

async fn pair_approve(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    let (_, fp, account_id) = match vault_device_owner(&s, &headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let pair_id = body["pair_id"].as_str().unwrap_or_default().to_string();
    let short_code = body["short_code"]
        .as_str()
        .unwrap_or_default()
        .to_uppercase();
    let approver_pub = body["approver_public_key"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let payload = body["encrypted_payload"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let Some(entry) = s.pairings.get_mut(&pair_id) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.short_code != short_code {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    }
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    if entry.encrypted_payload.is_some() {
        return error(StatusCode::CONFLICT, "pairing_already_approved");
    }
    if entry.sas_commit.is_some()
        && (entry.requester_nonce.is_none()
            || entry.approver_nonce.is_none()
            || entry.approver_public_key.as_deref() != Some(approver_pub.as_str()))
    {
        return error(StatusCode::BAD_REQUEST, "bad_request");
    }
    let new_tok = random();
    let tok_digest = digest(&new_tok);
    let label = entry.requester_label.clone();
    entry.account_id = Some(account_id.clone());
    entry.approver_public_key = Some(approver_pub);
    entry.encrypted_payload = Some(payload);
    entry.device_token = Some(new_tok);
    let now_ms = s.now_ms;
    s.tokens.insert(tok_digest.clone(), (fp, false));
    s.device_meta.insert(tok_digest, (label, now_ms));
    Json(json!({"approved": true, "account_id": account_id, "pair_id": pair_id})).into_response()
}

async fn pair_handoff(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut s = state.lock().unwrap();
    let (_, fp, account_id) = match vault_device_owner(&s, &headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let payload = body["encrypted_payload"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let label = body["label"]
        .as_str()
        .filter(|l| !l.trim().is_empty())
        .unwrap_or("Browser Web")
        .to_string();
    let pair_id = format!("hand_{}", &digest(&random())[..17]);
    let claim_secret = random();
    let claim_digest = digest(&claim_secret);
    let new_tok = random();
    let tok_digest = digest(&new_tok);
    let expires_ms = s.now_ms + 120_000;
    s.pairings.insert(
        pair_id.clone(),
        FakePairing {
            pair_id: pair_id.clone(),
            short_code: "HAND-OFF1".into(),
            claim_digest,
            requester_public_key: "handoff-v1".into(),
            requester_label: label.clone(),
            account_id: Some(account_id),
            approver_public_key: Some("handoff-v1".into()),
            sas_commit: None,
            requester_nonce: None,
            approver_nonce: None,
            encrypted_payload: Some(payload),
            device_token: Some(new_tok),
            claimed: false,
        },
    );
    let now_ms = s.now_ms;
    s.tokens.insert(tok_digest.clone(), (fp, false));
    s.device_meta.insert(tok_digest, (label, now_ms));
    Json(json!({
        "pair_id": pair_id,
        "claim_secret": claim_secret,
        "expires_ms": expires_ms,
    }))
    .into_response()
}

async fn pair_claim(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(pair_id): Path<String>,
) -> Response {
    let mut s = state.lock().unwrap();
    let claim_secret = headers
        .get("x-papyrus-pair-claim")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let claim_dig = digest(&claim_secret);
    let Some(entry) = s.pairings.get_mut(&pair_id) else {
        return error(StatusCode::NOT_FOUND, "pairing_not_found");
    };
    if entry.claim_digest != claim_dig {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if entry.claimed {
        return error(StatusCode::GONE, "pairing_expired");
    }
    let Some(payload) = entry.encrypted_payload.take() else {
        if entry.sas_commit.is_some() && entry.approver_nonce.is_some() {
            return Json(json!({
                "status": "sas_verify",
                "approver_public_key": entry.approver_public_key.clone(),
                "sas_commit": entry.sas_commit.clone(),
                "approver_nonce": entry.approver_nonce.clone(),
                "expires_ms": s.now_ms + 120_000,
            }))
            .into_response();
        }
        if entry.sas_commit.is_some() && entry.requester_nonce.is_none() {
            return Json(json!({
                "status": "sas_commit",
                "approver_public_key": entry.approver_public_key.clone(),
                "sas_commit": entry.sas_commit.clone(),
                "expires_ms": s.now_ms + 120_000,
            }))
            .into_response();
        }
        return Json(json!({"status": "pending", "expires_ms": s.now_ms + 120_000}))
            .into_response();
    };
    let tok = entry.device_token.take().unwrap_or_default();
    entry.claimed = true;
    Json(json!({
        "status": "approved",
        "account_id": entry.account_id.clone().unwrap_or_default(),
        "device_token": tok,
        "approver_public_key": entry.approver_public_key.clone().unwrap_or_default(),
        "encrypted_payload": payload,
    }))
    .into_response()
}

async fn list_devices(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let s = state.lock().unwrap();
    let (current_digest, fp, account_id) = match vault_device_owner(&s, &headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut devices: Vec<Value> = s
        .tokens
        .iter()
        .filter(|(_, (entry_fp, revoked))| *entry_fp == fp && !*revoked)
        .map(|(tok_dig, _)| {
            let (label, created_ms) = s
                .device_meta
                .get(tok_dig)
                .cloned()
                .unwrap_or_else(|| ("Connected device".into(), s.now_ms));
            json!({
                "id": &tok_dig[..16],
                "label": label,
                "created_ms": created_ms,
                "current": *tok_dig == current_digest,
            })
        })
        .collect();
    devices.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Json(json!({"account_id": account_id, "devices": devices})).into_response()
}

async fn revoke_device(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(dev_id): Path<String>,
) -> Response {
    let mut s = state.lock().unwrap();
    let (_, fp, _) = match vault_device_owner(&s, &headers) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(full_digest) = s
        .tokens
        .iter()
        .find(|(d, (entry_fp, revoked))| *entry_fp == fp && !*revoked && d.starts_with(&dev_id))
        .map(|(d, _)| d.clone())
    else {
        return error(StatusCode::NOT_FOUND, "device_missing");
    };
    if let Some(entry) = s.tokens.get_mut(&full_digest) {
        entry.1 = true;
    }
    s.sessions.retain(|_, session| session.2 != full_digest);
    Json(json!({"revoked": true, "id": dev_id})).into_response()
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
    raw_query: axum::extract::RawQuery,
    body: Bytes,
) -> Response {
    ledger(
        state,
        Path((account, String::new())),
        method,
        headers,
        raw_query,
        body,
    )
    .await
}

async fn ledger(
    State(state): State<Shared>,
    Path((account, rest)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    axum::extract::RawQuery(raw_query): axum::extract::RawQuery,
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
        let Ok(sig_arr) = <[u8; 64]>::try_from(signature.as_slice()) else {
            return error(StatusCode::UNAUTHORIZED, "unauthorized");
        };
        let ed_sig = Signature::from_bytes(&sig_arr);
        let alg = body.get("alg").and_then(Value::as_str);
        let ok = if public.len() == 32 {
            if !matches!(alg, None | Some("ed25519")) || !body["pq_signature"].is_null() {
                false
            } else {
                let message = format!("papyrus-vault-restore-v1\n{account}\n{nonce}");
                VerifyingKey::from_bytes(public[..32].try_into().unwrap())
                    .is_ok_and(|key| key.verify(message.as_bytes(), &ed_sig).is_ok())
            }
        } else if public.len() == VAULT_RECOVERY_V2_PK_BYTES {
            let pq_sig = URL_SAFE_NO_PAD
                .decode(body["pq_signature"].as_str().unwrap_or_default())
                .unwrap_or_default();
            if alg != Some(VAULT_RECOVERY_ALG_V2) || pq_sig.len() != ML_DSA_65_SIG_BYTES {
                false
            } else {
                let message = format!("papyrus-vault-restore-v2\n{account}\n{nonce}");
                let ed_ok = VerifyingKey::from_bytes(public[..32].try_into().unwrap())
                    .is_ok_and(|key| key.verify(message.as_bytes(), &ed_sig).is_ok());
                ed_ok
                    && verify_pq_payload(
                        ProofSuite::HybridMlDsa65,
                        &public[32..],
                        message.as_bytes(),
                        VAULT_RESTORE_V2_CTX,
                        &pq_sig,
                    )
            }
        } else {
            false
        };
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
        ("GET", "records") => {
            let q = raw_query.as_deref().unwrap_or("");
            let mut since: u64 = 0;
            let mut prefix = String::new();
            for pair in q.split('&').filter(|p| !p.is_empty()) {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "since" {
                        since = v.parse::<u64>().unwrap_or(0);
                    } else if k == "prefix" {
                        prefix = v.replace("%2F", "/").replace("%2f", "/");
                    }
                }
            }
            let vault = &s.vaults[&account];
            let records: Vec<Value> = vault
                .records
                .iter()
                .filter(|(key, rec)| {
                    rec.updated_ms >= since && (prefix.is_empty() || key.starts_with(&prefix))
                })
                .map(|(key, rec)| {
                    json!({
                        "key": key,
                        "revision": rec.revision,
                        "kind": rec.kind,
                        "size": if rec.deleted { 0 } else { rec.bytes.len() as u64 },
                        "updated_ms": rec.updated_ms,
                        "updated_by": rec.updated_by,
                        "deleted": rec.deleted,
                    })
                })
                .collect();
            Json(json!({ "records": records })).into_response()
        }
        ("GET", r) if r.starts_with("records/") => {
            let key = r.trim_start_matches("records/");
            if papyrus_core::sync::SyncRecordKind::from_key(key).is_none() {
                return error(StatusCode::BAD_REQUEST, "bad_request");
            }
            let Some(rec) = s.vaults[&account].records.get(key) else {
                return error(StatusCode::NOT_FOUND, "not_found");
            };
            if rec.deleted {
                return error(StatusCode::NOT_FOUND, "not_found");
            }
            (
                StatusCode::OK,
                [
                    ("content-type", "application/octet-stream".to_string()),
                    ("etag", format!("\"{}\"", rec.revision)),
                    ("x-papyrus-record-updated-ms", rec.updated_ms.to_string()),
                ],
                rec.bytes.clone(),
            )
                .into_response()
        }
        ("PUT", r) if r.starts_with("records/") => {
            let key = r.trim_start_matches("records/").to_string();
            let Some(kind) = papyrus_core::sync::SyncRecordKind::from_key(&key) else {
                return error(StatusCode::BAD_REQUEST, "bad_request");
            };
            if body.is_empty() {
                return error(StatusCode::BAD_REQUEST, "bad_request");
            }
            if body.len() > 16 * 1024 * 1024 {
                return error(StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large");
            }
            let if_match = headers
                .get("if-match")
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().trim_matches('"').to_string());
            let prev_size = {
                let vault = &s.vaults[&account];
                let existing = vault.records.get(&key);
                if let Some(ex) = existing.filter(|e| !e.deleted) {
                    if if_match.as_deref().is_none_or(|m| m != "*" && m != ex.revision) {
                        return (
                            StatusCode::PRECONDITION_FAILED,
                            Json(json!({
                                "error": "precondition_failed",
                                "current_revision": ex.revision,
                                "updated_ms": ex.updated_ms,
                            })),
                        )
                            .into_response();
                    }
                    ex.bytes.len() as i64
                } else {
                    if let Some(m) = if_match.as_deref() {
                        if m != "*" && !m.eq_ignore_ascii_case("none") {
                            return (
                                StatusCode::PRECONDITION_FAILED,
                                Json(json!({
                                    "error": "precondition_failed",
                                    "current_revision": existing.map(|e| e.revision.clone()),
                                    "updated_ms": existing.map(|e| e.updated_ms),
                                })),
                            )
                                .into_response();
                        }
                    }
                    0
                }
            };
            let current_used = FakeState::stored_bytes(&s.vaults[&account]) as i64;
            let next_used = current_used - prev_size + (body.len() as i64);
            if next_used > s.vaults[&account].quota as i64 {
                return error(StatusCode::INSUFFICIENT_STORAGE, "vault_full");
            }
            s.now_ms += 1;
            let now = s.now_ms;
            let revision = random();
            let kind_str = if key == "provider-keys" {
                "provider-keys".to_string()
            } else {
                serde_json::to_value(kind)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| "doc_meta".into())
            };
            let rec = FakeRecord {
                revision: revision.clone(),
                kind: kind_str.clone(),
                bytes: body.to_vec(),
                updated_ms: now,
                updated_by: session_device,
                deleted: false,
            };
            let size = rec.bytes.len();
            let updated_by = rec.updated_by.clone();
            s.vaults.get_mut(&account).unwrap().records.insert(key.clone(), rec);
            (
                StatusCode::OK,
                [
                    ("etag", format!("\"{}\"", revision)),
                    ("x-papyrus-record-updated-ms", now.to_string()),
                ],
                Json(json!({
                    "key": key,
                    "revision": revision,
                    "kind": kind_str,
                    "size": size,
                    "updated_ms": now,
                    "updated_by": updated_by,
                })),
            )
                .into_response()
        }
        ("DELETE", r) if r.starts_with("records/") => {
            let key = r.trim_start_matches("records/").to_string();
            if papyrus_core::sync::SyncRecordKind::from_key(&key).is_none() {
                return error(StatusCode::BAD_REQUEST, "bad_request");
            }
            let if_match = headers
                .get("if-match")
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().trim_matches('"').to_string());
            let Some(existing) = s.vaults[&account].records.get(&key).cloned() else {
                return error(StatusCode::NOT_FOUND, "not_found");
            };
            if existing.deleted {
                return error(StatusCode::NOT_FOUND, "not_found");
            }
            if let Some(m) = if_match.as_deref() {
                if m != "*" && m != existing.revision {
                    return (
                        StatusCode::PRECONDITION_FAILED,
                        Json(json!({
                            "error": "precondition_failed",
                            "current_revision": existing.revision,
                            "updated_ms": existing.updated_ms,
                        })),
                    )
                        .into_response();
                }
            }
            s.now_ms += 1;
            let now = s.now_ms;
            let revision = random();
            if let Some(rec) = s.vaults.get_mut(&account).unwrap().records.get_mut(&key) {
                rec.revision = revision.clone();
                rec.bytes.clear();
                rec.updated_ms = now;
                rec.updated_by = session_device;
                rec.deleted = true;
            }
            Json(json!({ "key": key, "deleted": true, "revision": revision, "updated_ms": now })).into_response()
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
    let (title, author, version_index, content_hash, plugin_name) = if meta["kind"] == "skills" {
        let verified = crate::plugins::store_package::verify_signed_skill_package(&artifact);
        if verified.verdict != crate::plugins::store_package::SkillPackageVerdict::Verified {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "not_verified");
        }
        if verified.author != fingerprint {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "signed_by_another");
        }
        (
            verified.title,
            verified.author,
            verified.version_index,
            verified.content_hash,
            Some(verified.plugin_name),
        )
    } else {
        let presented = crate::ledger::proof::verify_presented(&artifact);
        let Some(entry) = presented
            .entry
            .filter(|_| presented.verdict == crate::ledger::proof::Verdict::Verified)
        else {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "not_verified");
        };
        if entry.author != fingerprint {
            return error(StatusCode::UNPROCESSABLE_ENTITY, "signed_by_another");
        }
        (
            crate::ledger::proof::title_of(std::str::from_utf8(&artifact).unwrap_or_default()),
            entry.author.clone(),
            entry.display_version(),
            entry.content_hash.clone(),
            None,
        )
    };
    let mut s = state.lock().unwrap();
    s.offers
        .push((meta.clone(), artifact.clone(), picture.clone()));
    let id = random()[..22].to_string();
    let mut public = json!({
        "item_id": id, "title": title,
        "author_name": meta["author_name"], "author_fingerprint": author, "kind": meta["kind"],
        "summary": meta["summary"], "description": meta["description"], "version_index": version_index,
        "size_bytes": artifact.len(), "content_hash": content_hash, "listed_ms": s.now_ms,
    });
    if let Some(plugin_name) = plugin_name {
        public["plugin_name"] = json!(plugin_name);
    }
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
    let origin = s.origin.clone();
    let verified = verify_fake_challenge_sig(
        &body,
        &fingerprint,
        |pq_pk_b64| {
            crate::store_client::get_message_v2(&origin, &fingerprint, &id, &code, pq_pk_b64)
        },
        b"papyrus-store-get-v2",
    );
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
