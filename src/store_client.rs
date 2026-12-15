//! The Papyrus Store client (SYS-PAP-218, DET-PAP-369, REQ-PAP-370).
//!
//! Connect an identity with a signed single-use challenge, keep the device
//! token only in this computer's secret store, and talk to the Vault routes.
//! No token, session or key is ever serialized by this module.

use std::time::Duration;

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::json;

use crate::ledger::identity::NodeIdentity;
use crate::secrets;
use papyrus_proof::ProofSuite;

pub const HYBRID_PQ_ALG: &str = "ed25519+ml-dsa-65";

pub const PRODUCTION_ORIGIN: &str = "https://store.papyrusapp.net";
pub const STORE_URL_ENV: &str = "PAPYRUS_STORE_URL";
/// The preview Store's test key (REQ-PAP-376), read only by development
/// builds and sent as [`TEST_KEY_HEADER`]; release builds never read it.
pub const STORE_TEST_KEY_ENV: &str = "PAPYRUS_STORE_TEST_KEY";
pub const TEST_KEY_HEADER: &str = "x-papyrus-test-key";

/// The test key rule: a development build sends a non-empty key from the
/// environment; a release build never does.
pub fn test_key_from(value: Option<&str>, development: bool) -> Option<String> {
    if !development {
        return None;
    }
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The Store base address rule (REQ-PAP-370): release builds always use the
/// production origin; a development or test build may name another address,
/// which must be `https://…` or `http://127.0.0.1` / `http://localhost`.
pub fn base_from(value: Option<&str>, development: bool) -> Result<String, String> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(PRODUCTION_ORIGIN.into());
    };
    if !development {
        return Ok(PRODUCTION_ORIGIN.into());
    }
    let refuse = || {
        Err(format!(
            "{STORE_URL_ENV} must be an https:// address, or http://127.0.0.1 or http://localhost for testing"
        ))
    };
    let Ok(url) = reqwest::Url::parse(value) else {
        return refuse();
    };
    let allowed = match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost")),
        _ => false,
    };
    if !allowed || url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return refuse();
    }
    Ok(url.origin().ascii_serialization())
}

pub(crate) fn development_build() -> bool {
    // REQ-PAP-370 / REQ-PAP-376 / DET-PAP-369 (issue #1845): strictly
    // compile-time; runtime environment variables never enable Store URL or
    // test-key overrides in a shipping release binary.
    cfg!(any(test, debug_assertions, feature = "development-build"))
}

/// The Store origin this process talks to. Called at startup, so a bad
/// `PAPYRUS_STORE_URL` stops Papyrus with a plain reason.
pub fn store_base() -> Result<String, String> {
    base_from(
        std::env::var(STORE_URL_ENV).ok().as_deref(),
        development_build(),
    )
}

/// A listing id as one path segment: the Store's 22 URL-safe characters only.
fn is_id22(value: &str) -> bool {
    value.len() == 22
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn path_part(item_id: &str) -> StoreResult<&str> {
    if is_id22(item_id) {
        Ok(item_id)
    } else {
        Err(StoreError::new(
            "not_found",
            "the Store has no such document",
        ))
    }
}

fn vault_id_part<'a>(value: &'a str, label: &str) -> StoreResult<&'a str> {
    if is_id22(value) {
        Ok(value)
    } else {
        Err(StoreError::new("bad_request", format!("invalid {label}")))
    }
}

fn chunk_id_part(id: &str) -> StoreResult<&str> {
    if id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(id)
    } else {
        Err(StoreError::new("bad_request", "invalid chunk_id"))
    }
}

fn device_id_part(id: &str) -> StoreResult<&str> {
    if id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(id)
    } else {
        Err(StoreError::new("bad_request", "invalid device_id"))
    }
}

fn short_code_part(code: &str) -> StoreResult<String> {
    let normalized = code.trim().to_ascii_uppercase();
    let bytes = normalized.as_bytes();
    let valid_char = |b: u8| matches!(b, b'2'..=b'9' | b'A'..=b'H' | b'J'..=b'N' | b'P'..=b'Z');
    if bytes.len() == 9
        && bytes[4] == b'-'
        && bytes[..4].iter().all(|&b| valid_char(b))
        && bytes[5..].iter().all(|&b| valid_char(b))
    {
        Ok(normalized)
    } else {
        Err(StoreError::new("bad_request", "invalid short_code"))
    }
}

fn record_key_part(key: &str) -> StoreResult<&str> {
    let bad = || StoreError::new("bad_request", "invalid record_key");
    if matches!(
        key,
        "index" | "preferences" | "folders" | "shield" | "provider-keys"
    ) {
        return Ok(key);
    }
    let Some(rest) = key.strip_prefix("doc/") else {
        return Err(bad());
    };
    let (doc_id, tail) = match rest.split_once('/') {
        Some((doc_id, tail)) => (doc_id, Some(tail)),
        None => (rest, None),
    };
    if doc_id.is_empty()
        || doc_id.len() > 64
        || !doc_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(bad());
    }
    match tail {
        None | Some("meta" | "body" | "search" | "chat") => Ok(key),
        Some(sub) => {
            let Some(asset) = sub.strip_prefix("asset/") else {
                return Err(bad());
            };
            if asset.is_empty()
                || asset.len() > 64
                || asset == "."
                || asset == ".."
                || !asset
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
            {
                return Err(bad());
            }
            Ok(key)
        }
    }
}

/// The one Store client the local Store routes use (issue #1697), installed at
/// startup beside the Vault's.
static SHARED: std::sync::RwLock<Option<StoreClient>> = std::sync::RwLock::new(None);

pub fn install_shared(client: StoreClient) {
    *SHARED.write().expect("shared store client lock poisoned") = Some(client);
}

pub fn shared() -> Option<StoreClient> {
    SHARED
        .read()
        .expect("shared store client lock poisoned")
        .clone()
}

/// What an identity may do at the Store (DET-PAP-420).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct DropAiLeaseSpec {
    pub lease_source: String,
    pub provider: String,
    pub model: String,
    pub api_key: String,
    pub max_turns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CreateDropRequest {
    pub drop_id: String,
    pub unlock_verifier_hash: String,
    pub outbound_b64: String,
    pub expires_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<DropAiLeaseSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct RemoteDropInfo {
    pub drop_id: String,
    pub status: String,
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub expires_ms: u64,
    #[serde(default)]
    pub opened_ms: Option<u64>,
    #[serde(default)]
    pub returned_ms: Option<u64>,
    #[serde(default)]
    pub revoked_ms: Option<u64>,
    #[serde(default)]
    pub outbound_bytes: u64,
    #[serde(default)]
    pub return_bytes: u64,
    #[serde(default)]
    pub ai_enabled: bool,
    #[serde(default)]
    pub ai_provider: Option<String>,
    #[serde(default)]
    pub ai_model: Option<String>,
    #[serde(default)]
    pub ai_max_turns: u32,
    #[serde(default)]
    pub ai_turns_used: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CreateKeyLeaseRequest {
    pub lease_id: String,
    pub borrower_fingerprint: String,
    pub provider: String,
    pub endpoint: String,
    pub custom_endpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
    pub allowed_models: Vec<String>,
    pub share_cloud_b64: String,
    pub max_turns: u32,
    pub allow_web_search: bool,
    pub allow_file_uploads: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    pub lender_name: String,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TopUpKeyLeaseRequest {
    #[serde(default)]
    pub add_turns: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Default)]
pub struct RevokeAllKeyLeasesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borrower_fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct RevokeAllKeyLeasesResponse {
    pub revoked_count: u64,
    #[serde(default)]
    pub lease_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct RemoteKeyLeaseInfo {
    pub lease_id: String,
    pub lender_fingerprint: String,
    pub borrower_fingerprint: String,
    #[serde(default)]
    pub lender_name: String,
    pub status: String,
    pub provider: String,
    pub endpoint: String,
    #[serde(default)]
    pub custom_endpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default)]
    pub max_turns: u32,
    #[serde(default)]
    pub turns_used: u32,
    #[serde(default)]
    pub turns_remaining: u32,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default)]
    pub allow_web_search: bool,
    #[serde(default)]
    pub allow_file_uploads: bool,
    #[serde(default)]
    pub max_output_tokens: u32,
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub expires_ms: u64,
    #[serde(default)]
    pub last_used_ms: Option<u64>,
    #[serde(default)]
    pub revoked_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KeyLeaseSessionResponse {
    pub lease_token: String,
    pub expires_ms: u64,
    pub status: String,
    pub turns_used: u32,
    pub max_turns: u32,
    pub turns_remaining: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KeyLeaseCheckoutResponse {
    pub lease_id: String,
    pub turn_seq: u32,
    pub share_cloud_b64: String,
    pub usage_report_token: String,
    pub turns_used: u32,
    pub turns_remaining: u32,
    pub max_turns: u32,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct KeyLeaseUsageRequest {
    pub turn_seq: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KeyLeaseUsageResponse {
    pub ok: bool,
    #[serde(default)]
    pub idempotent: bool,
    pub lease_id: String,
    pub turn_seq: u32,
    pub turns_used: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct StoreRole {
    pub fingerprint: String,
    pub publisher: bool,
    pub owner: bool,
}

/// A listed document's public fields (DET-PAP-420).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct StoreItem {
    pub item_id: String,
    pub title: String,
    pub author_name: String,
    pub author_fingerprint: String,
    pub kind: String,
    pub summary: String,
    pub description: String,
    pub version_index: u64,
    pub size_bytes: u64,
    pub content_hash: String,
    pub listed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_name: Option<String>,
}

pub fn connect_message_v2(
    origin: &str,
    fingerprint: &str,
    challenge_id: &str,
    code: &str,
    pq_public_key_b64: &str,
) -> String {
    [
        "papyrus-store-connect-v2",
        origin,
        fingerprint,
        challenge_id,
        code,
        pq_public_key_b64,
    ]
    .join("\n")
}

pub fn get_message_v2(
    origin: &str,
    fingerprint: &str,
    item_id: &str,
    code: &str,
    pq_public_key_b64: &str,
) -> String {
    [
        "papyrus-store-get-v2",
        origin,
        fingerprint,
        item_id,
        code,
        pq_public_key_b64,
    ]
    .join("\n")
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct PairingLookup {
    pub pair_id: String,
    pub short_code: String,
    pub requester_public_key: String,
    pub requester_label: String,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct PairingSasStatus {
    pub status: String,
    pub pair_id: String,
    pub short_code: String,
    pub requester_nonce: Option<String>,
    pub approver_nonce: Option<String>,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct HandoffCreated {
    pub pair_id: String,
    pub claim_secret: String,
    pub expires_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct VaultDevice {
    pub id: String,
    pub label: String,
    pub created_ms: u64,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError {
    pub code: String,
    pub message: String,
    pub retry_after: Option<Duration>,
}

impl StoreError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retry_after: None,
        }
    }

    fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }

    /// Network failures, a busy or unavailable Store, and the Store's rate
    /// limit are retried like a lost connection (DET-PAP-369, DET-PAP-371).
    pub fn retryable(&self) -> bool {
        matches!(
            self.code.as_str(),
            "network" | "storage_busy" | "storage_unavailable" | "too_many_requests"
        )
    }
}

/// Jittered backoff delay (DET-PAP-369, issue #1883): starts at
/// `max(base, retry_after)` and adds up to 50% positive jitter so retry
/// waves desynchronize without retrying before the server's requested wait.
pub fn retry_delay(base: Duration, retry_after: Option<Duration>) -> Duration {
    let floor = retry_after.map_or(base, |wait| wait.max(base));
    let max_jitter_ms = u64::try_from(floor.as_millis() / 2).unwrap_or(u64::MAX);
    if max_jitter_ms == 0 {
        return floor;
    }
    let mut random_bytes = [0u8; 8];
    let extra_ms = if getrandom::fill(&mut random_bytes).is_ok() {
        u64::from_le_bytes(random_bytes) % (max_jitter_ms + 1)
    } else {
        0
    };
    floor + Duration::from_millis(extra_ms)
}

fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    let seconds = raw.parse::<u64>().ok()?;
    if seconds == 0 {
        return None;
    }
    Some(Duration::from_secs(seconds.clamp(1, 60)))
}

#[cfg(not(test))]
const READ_BACKOFF: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(8),
    Duration::from_secs(30),
];
#[cfg(test)]
const READ_BACKOFF: [Duration; 3] = [
    Duration::from_millis(5),
    Duration::from_millis(10),
    Duration::from_millis(20),
];

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// A Vault session (30 minutes). The token is secret: no Debug shows it.
#[derive(Clone)]
pub struct VaultSession {
    pub account_id: String,
    token: String,
    pub expires_ms: u64,
    pub writer: bool,
}

impl std::fmt::Debug for VaultSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultSession")
            .field("account_id", &self.account_id)
            .field("expires_ms", &self.expires_ms)
            .field("writer", &self.writer)
            .finish_non_exhaustive()
    }
}

impl VaultSession {
    pub fn restore(account_id: String, token: String, expires_ms: u64) -> Self {
        Self {
            account_id,
            token,
            expires_ms,
            writer: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct GenerationSummary {
    pub generation_id: String,
    pub created_ms: u64,
    pub chunk_count: u64,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct VaultStatus {
    pub quota_bytes: u64,
    pub stored_bytes: u64,
    pub writer: bool,
    pub generations: Vec<GenerationSummary>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DeletionStatus {
    pub removing: bool,
    pub exists: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestManifest {
    pub generation_id: String,
    pub created_ms: u64,
    pub manifest: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordPutResult {
    Ok { revision: String, updated_ms: u64 },
    Conflict { current_revision: Option<String> },
}

#[derive(Clone)]
pub struct StoreClient {
    origin: String,
    http: reqwest::Client,
    test_key: Option<String>,
}

impl std::fmt::Debug for StoreClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreClient")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

const MAX_JSON_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CHUNK_RESPONSE_BYTES: usize = 4 * 1024 * 1024 + 64;
const MAX_PICTURE_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ARTIFACT_RESPONSE_BYTES: usize = 50 * 1024 * 1024;
const MAX_ERROR_RESPONSE_BYTES: usize = 64 * 1024;

async fn read_bounded_bytes(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> StoreResult<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|declared| declared > max_bytes as u64)
    {
        return Err(StoreError::new(
            "too_large",
            "the Papyrus Store sent an oversized response",
        ));
    }
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        StoreError::new(
            "network",
            format!("the Papyrus Store answer was cut off: {error}"),
        )
    })? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(StoreError::new(
                "too_large",
                "the Papyrus Store sent an oversized response",
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
    #[serde(default)]
    message: String,
}

impl StoreClient {
    pub fn new() -> Result<Self, String> {
        let mut client = Self::with_origin(&store_base()?);
        client.test_key = test_key_from(
            std::env::var(STORE_TEST_KEY_ENV).ok().as_deref(),
            development_build(),
        );
        Ok(client)
    }

    pub fn with_origin(origin: &str) -> Self {
        let http = crate::http_client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .expect("a TLS HTTP client can be built");
        Self {
            origin: origin.trim_end_matches('/').to_string(),
            http,
            test_key: None,
        }
    }

    /// Send the preview Store's test key with every request.
    pub fn with_test_key(mut self, key: Option<String>) -> Self {
        self.test_key = key;
        self
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn test_key(&self) -> Option<&str> {
        self.test_key.as_deref()
    }

    /// The secret-store account of a device token: `<origin> <fingerprint>`.
    pub fn token_account(&self, fingerprint: &str) -> String {
        format!("{} {fingerprint}", self.origin)
    }

    pub fn device_token(&self, fingerprint: &str) -> Result<Option<String>, String> {
        secrets::get_item(secrets::STORE_SERVICE, &self.token_account(fingerprint))
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> StoreResult<reqwest::Response> {
        let request = match &self.test_key {
            Some(key) => request.header(TEST_KEY_HEADER, key),
            None => request,
        };
        let response = request.send().await.map_err(|error| {
            StoreError::new(
                "network",
                format!("the Papyrus Store could not be reached: {error}"),
            )
        })?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let retry_after = parse_retry_after(response.headers());
        match read_bounded_bytes(response, MAX_ERROR_RESPONSE_BYTES)
            .await
            .ok()
            .and_then(|raw| serde_json::from_slice::<ErrorBody>(&raw).ok())
        {
            Some(body) => {
                Err(StoreError::new(&body.error, body.message).with_retry_after(retry_after))
            }
            None => Err(StoreError::new(
                if status.is_server_error() {
                    "storage_unavailable"
                } else {
                    "unexpected"
                },
                format!("the Papyrus Store answered {status}"),
            )
            .with_retry_after(retry_after)),
        }
    }

    async fn retry_read<T, F, Fut>(&self, mut call: F) -> StoreResult<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = StoreResult<T>>,
    {
        let mut attempt = 0;
        loop {
            match call().await {
                Err(error) if error.retryable() && attempt < READ_BACKOFF.len() => {
                    let server_wait = if cfg!(test) { None } else { error.retry_after };
                    tokio::time::sleep(retry_delay(READ_BACKOFF[attempt], server_wait)).await;
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> StoreResult<T> {
        let response = self.send(request).await?;
        let bytes = read_bounded_bytes(response, MAX_JSON_RESPONSE_BYTES).await?;
        serde_json::from_slice::<T>(&bytes).map_err(|error| {
            StoreError::new(
                "unexpected",
                format!("the Papyrus Store answered unexpectedly: {error}"),
            )
        })
    }

    // ---- connect (REQ-PAP-370) --------------------------------------------

    /// Connect an identity: challenge, sign, complete, keep the token in the
    /// secret store. The private key never leaves `NodeIdentity`.
    pub async fn connect(&self, identity: &NodeIdentity, label: &str) -> StoreResult<()> {
        #[derive(Deserialize)]
        struct Challenge {
            challenge_id: String,
            code: String,
        }
        #[derive(Deserialize)]
        struct Token {
            token: String,
        }
        let fingerprint = identity.fingerprint();
        let challenge: Challenge = self
            .json(
                self.http
                    .post(self.url("/v1/connect/challenge"))
                    .json(&json!({"fingerprint": fingerprint})),
            )
            .await?;
        let pq_public_key_b64 = URL_SAFE_NO_PAD.encode(identity.ml_dsa_65_public_key_bytes());
        let message = connect_message_v2(
            &self.origin,
            &fingerprint,
            &challenge.challenge_id,
            &challenge.code,
            &pq_public_key_b64,
        );
        let signature = identity.sign(message.as_bytes());
        let (_, pq_sig_hex) = identity
            .sign_pq(
                ProofSuite::HybridMlDsa65,
                message.as_bytes(),
                b"papyrus-store-connect-v2",
            )
            .map_err(|error| StoreError::new("signing_failed", error.to_string()))?;
        let pq_sig_bytes = papyrus_proof::hex_decode(&pq_sig_hex)
            .map_err(|error| StoreError::new("signing_failed", error.to_string()))?;
        let pq_signature_b64 = URL_SAFE_NO_PAD.encode(pq_sig_bytes);
        let token: Token = self
            .json(
                self.http
                    .post(self.url("/v1/connect/complete"))
                    .json(&json!({
                        "challenge_id": challenge.challenge_id,
                        "fingerprint": fingerprint,
                        "public_key": URL_SAFE_NO_PAD.encode(identity.public_key().as_bytes()),
                        "signature": URL_SAFE_NO_PAD.encode(signature.to_bytes()),
                        "alg": HYBRID_PQ_ALG,
                        "pq_public_key": pq_public_key_b64,
                        "pq_signature": pq_signature_b64,
                        "label": label,
                    })),
            )
            .await?;
        secrets::set_item(
            secrets::STORE_SERVICE,
            &self.token_account(&fingerprint),
            &token.token,
        )
        .map_err(|error| StoreError::new("secret_store", error))
    }

    /// Connect unless a device token for this identity is already kept.
    pub async fn ensure_connected(&self, identity: &NodeIdentity, label: &str) -> StoreResult<()> {
        match self.device_token(&identity.fingerprint()) {
            Ok(Some(_)) => Ok(()),
            Ok(None) => self.connect(identity, label).await,
            Err(error) => Err(StoreError::new("secret_store", error)),
        }
    }

    /// Revoke the device token at the Store (which ends its Vault sessions)
    /// and delete the secret-store item.
    pub async fn disconnect(&self, fingerprint: &str) -> StoreResult<()> {
        let token = self.token(fingerprint)?;
        match self
            .send(
                self.http
                    .delete(self.url("/v1/connect"))
                    .bearer_auth(&token),
            )
            .await
        {
            Ok(_) => {}
            Err(error) if error.code == "unauthorized" => {}
            Err(error) => return Err(error),
        }
        secrets::delete_item(secrets::STORE_SERVICE, &self.token_account(fingerprint))
            .map_err(|error| StoreError::new("secret_store", error))
    }

    fn token(&self, fingerprint: &str) -> StoreResult<String> {
        self.device_token(fingerprint)
            .map_err(|error| StoreError::new("secret_store", error))?
            .ok_or_else(|| {
                StoreError::new(
                    "not_connected",
                    "this identity is not connected to the Papyrus Store",
                )
            })
    }

    // ---- Vault, directory side --------------------------------------------

    /// Create the identity's Vault under an account id the app chose, so the
    /// wrapped key it sends is already bound to it (DET-PAP-368).
    pub async fn create_vault(
        &self,
        fingerprint: &str,
        account_id: &str,
        access_public_key: &str,
        wrapped_key: &str,
    ) -> StoreResult<(String, u64)> {
        #[derive(Deserialize)]
        struct Created {
            account_id: String,
            quota_bytes: u64,
        }
        let token = self.token(fingerprint)?;
        let created: Created = self
            .json(
                self.http
                    .post(self.url("/v1/vaults"))
                    .bearer_auth(&token)
                    .json(&json!({"account_id": account_id, "access_public_key": access_public_key, "wrapped_key": wrapped_key})),
            )
            .await?;
        Ok((created.account_id, created.quota_bytes))
    }

    pub async fn open_session(&self, fingerprint: &str) -> StoreResult<VaultSession> {
        #[derive(Deserialize)]
        struct Opened {
            account_id: String,
            session: String,
            expires_ms: u64,
            writer: bool,
        }
        let token = self.token(fingerprint)?;
        let opened: Opened = self
            .json(
                self.http
                    .post(self.url("/v1/vaults/session"))
                    .bearer_auth(&token),
            )
            .await?;
        Ok(VaultSession {
            account_id: opened.account_id,
            token: opened.session,
            expires_ms: opened.expires_ms,
            writer: opened.writer,
        })
    }

    pub async fn restore_challenge(
        &self,
        access_public_key: &str,
    ) -> StoreResult<(String, String)> {
        #[derive(Deserialize)]
        struct Nonce {
            account_id: String,
            nonce: String,
        }
        let nonce: Nonce = self
            .retry_read(|| async {
                self.json(
                    self.http
                        .post(self.url("/v1/vaults/restore/challenge"))
                        .json(&json!({"access_public_key": access_public_key})),
                )
                .await
            })
            .await?;
        Ok((nonce.account_id, nonce.nonce))
    }

    // ---- Vault, ledger side -----------------------------------------------

    fn vault_url(&self, account_id: &str, rest: &str) -> StoreResult<String> {
        let account_id = vault_id_part(account_id, "account_id")?;
        if rest.is_empty() {
            Ok(self.url(&format!("/v1/vaults/{account_id}")))
        } else {
            Ok(self.url(&format!("/v1/vaults/{account_id}/{rest}")))
        }
    }

    pub async fn status(&self, session: &VaultSession) -> StoreResult<VaultStatus> {
        let url = self.vault_url(&session.account_id, "")?;
        self.json(self.http.get(url).bearer_auth(&session.token))
            .await
    }

    pub async fn claim_writer(&self, session: &VaultSession) -> StoreResult<()> {
        let url = self.vault_url(&session.account_id, "writer")?;
        self.send(self.http.post(url).bearer_auth(&session.token))
            .await?;
        Ok(())
    }

    pub async fn missing(
        &self,
        session: &VaultSession,
        ids: &[String],
    ) -> StoreResult<Vec<String>> {
        #[derive(Deserialize)]
        struct Missing {
            missing: Vec<String>,
        }
        let url = self.vault_url(&session.account_id, "chunks/missing")?;
        let mut out = Vec::new();
        for batch in ids.chunks(1000) {
            let answer: Missing = self
                .json(
                    self.http
                        .post(url.as_str())
                        .bearer_auth(&session.token)
                        .json(&json!({"ids": batch})),
                )
                .await?;
            out.extend(answer.missing);
        }
        Ok(out)
    }

    pub async fn put_chunk(
        &self,
        session: &VaultSession,
        id: &str,
        object: Vec<u8>,
    ) -> StoreResult<()> {
        let id = chunk_id_part(id)?;
        let url = self.vault_url(&session.account_id, &format!("chunks/{id}"))?;
        self.send(
            self.http
                .put(url)
                .bearer_auth(&session.token)
                .header("content-type", "application/octet-stream")
                .body(object),
        )
        .await?;
        Ok(())
    }

    pub async fn commit(
        &self,
        session: &VaultSession,
        generation_id: &str,
        manifest: &[u8],
        chunk_ids: &[String],
    ) -> StoreResult<()> {
        let url = self.vault_url(&session.account_id, "generations")?;
        self.send(
            self.http
                .post(url)
                .bearer_auth(&session.token)
                .json(&json!({
                    "generation_id": generation_id,
                    "manifest": URL_SAFE_NO_PAD.encode(manifest),
                    "chunk_ids": chunk_ids,
                })),
        )
        .await?;
        Ok(())
    }

    pub async fn change_recovery(
        &self,
        session: &VaultSession,
        access_public_key: &str,
        wrapped_key: &str,
    ) -> StoreResult<()> {
        let url = self.vault_url(&session.account_id, "recovery")?;
        self.send(
            self.http
                .put(url)
                .bearer_auth(&session.token)
                .json(&json!({"access_public_key": access_public_key, "wrapped_key": wrapped_key})),
        )
        .await?;
        Ok(())
    }

    pub async fn delete_vault(&self, session: &VaultSession) -> StoreResult<()> {
        let url = self.vault_url(&session.account_id, "")?;
        self.send(self.http.delete(url).bearer_auth(&session.token))
            .await?;
        Ok(())
    }

    pub async fn lookup_pairing_by_code(
        &self,
        fingerprint: &str,
        short_code: &str,
    ) -> StoreResult<PairingLookup> {
        let short_code = short_code_part(short_code)?;
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .get(self.url(&format!("/v1/vaults/pair/code/{short_code}")))
                .bearer_auth(&token),
        )
        .await
    }

    pub async fn commit_pairing_sas(
        &self,
        fingerprint: &str,
        pair_id: &str,
        short_code: &str,
        approver_public_key: &str,
        sas_commit: &str,
    ) -> StoreResult<()> {
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .post(self.url("/v1/vaults/pair/sas-commit"))
                .bearer_auth(&token)
                .json(&json!({
                    "pair_id": pair_id,
                    "short_code": short_code,
                    "approver_public_key": approver_public_key,
                    "sas_commit": sas_commit,
                })),
        )
        .await?;
        Ok(())
    }

    pub async fn get_pairing_sas_status(
        &self,
        fingerprint: &str,
        pair_id: &str,
    ) -> StoreResult<PairingSasStatus> {
        let pair_id = vault_id_part(pair_id, "pair_id")?;
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .get(self.url(&format!("/v1/vaults/pair/sas/{pair_id}")))
                .bearer_auth(&token),
        )
        .await
    }

    pub async fn reveal_pairing_sas(
        &self,
        fingerprint: &str,
        pair_id: &str,
        short_code: &str,
        approver_nonce: &str,
    ) -> StoreResult<()> {
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .post(self.url("/v1/vaults/pair/sas-reveal"))
                .bearer_auth(&token)
                .json(&json!({
                    "pair_id": pair_id,
                    "short_code": short_code,
                    "approver_nonce": approver_nonce,
                })),
        )
        .await?;
        Ok(())
    }

    pub async fn approve_pairing(
        &self,
        fingerprint: &str,
        pair_id: &str,
        short_code: &str,
        approver_public_key: &str,
        encrypted_payload: &str,
    ) -> StoreResult<()> {
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .post(self.url("/v1/vaults/pair/approve"))
                .bearer_auth(&token)
                .json(&json!({
                    "pair_id": pair_id,
                    "short_code": short_code,
                    "approver_public_key": approver_public_key,
                    "encrypted_payload": encrypted_payload,
                })),
        )
        .await?;
        Ok(())
    }

    pub async fn create_pairing_handoff(
        &self,
        fingerprint: &str,
        label: &str,
        encrypted_payload: &str,
    ) -> StoreResult<HandoffCreated> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url("/v1/vaults/pair/handoff"))
                .bearer_auth(&token)
                .json(&json!({
                    "label": label,
                    "encrypted_payload": encrypted_payload,
                })),
        )
        .await
    }

    pub async fn list_vault_devices(&self, fingerprint: &str) -> StoreResult<Vec<VaultDevice>> {
        #[derive(Deserialize)]
        struct DevicesResponse {
            devices: Vec<VaultDevice>,
        }
        let token = self.token(fingerprint)?;
        let resp: DevicesResponse = self
            .json(
                self.http
                    .get(self.url("/v1/vaults/devices"))
                    .bearer_auth(&token),
            )
            .await?;
        Ok(resp.devices)
    }

    pub async fn revoke_vault_device(&self, fingerprint: &str, device_id: &str) -> StoreResult<()> {
        let device_id = device_id_part(device_id)?;
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .delete(self.url(&format!("/v1/vaults/devices/{device_id}")))
                .bearer_auth(&token),
        )
        .await?;
        Ok(())
    }

    pub async fn list_vault_records(
        &self,
        session: &VaultSession,
        since: u64,
        prefix: Option<&str>,
    ) -> StoreResult<Vec<papyrus_core::sync::SyncRecordDescriptor>> {
        #[derive(Deserialize)]
        struct RecordsList {
            records: Vec<papyrus_core::sync::SyncRecordDescriptor>,
        }
        let mut url = reqwest::Url::parse(&self.vault_url(&session.account_id, "records")?)
            .map_err(|e| StoreError::new("unexpected", e.to_string()))?;
        if since > 0 || prefix.is_some_and(|p| !p.is_empty()) {
            let mut qp = url.query_pairs_mut();
            if since > 0 {
                qp.append_pair("since", &since.to_string());
            }
            if let Some(p) = prefix.filter(|p| !p.is_empty()) {
                qp.append_pair("prefix", p);
            }
        }
        let resp: RecordsList = self
            .json(self.http.get(url).bearer_auth(&session.token))
            .await?;
        Ok(resp.records)
    }

    pub async fn get_vault_record(
        &self,
        session: &VaultSession,
        record_key: &str,
    ) -> StoreResult<Option<(Vec<u8>, String, u64)>> {
        let record_key = record_key_part(record_key)?;
        let url = self.vault_url(&session.account_id, &format!("records/{record_key}"))?;
        let response = match self
            .send(self.http.get(url).bearer_auth(&session.token))
            .await
        {
            Ok(resp) => resp,
            Err(err) if err.code == "not_found" => return Ok(None),
            Err(err) => return Err(err),
        };
        let revision = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().trim_matches('"').to_string())
            .unwrap_or_default();
        let updated_ms = response
            .headers()
            .get("x-papyrus-record-updated-ms")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let bytes = read_bounded_bytes(response, 16 * 1024 * 1024).await?;
        Ok(Some((bytes, revision, updated_ms)))
    }

    pub async fn put_vault_record(
        &self,
        session: &VaultSession,
        record_key: &str,
        body: Vec<u8>,
        expected_revision: Option<&str>,
    ) -> StoreResult<RecordPutResult> {
        let record_key = record_key_part(record_key)?;
        let url = self.vault_url(&session.account_id, &format!("records/{record_key}"))?;
        let mut req = self
            .http
            .put(url)
            .bearer_auth(&session.token)
            .header("content-type", "application/octet-stream");
        if let Some(rev) = expected_revision.filter(|r| !r.is_empty()) {
            req = req.header("if-match", format!("\"{}\"", rev.trim_matches('"')));
        }
        if let Some(key) = &self.test_key {
            req = req.header(TEST_KEY_HEADER, key);
        }
        let response = req.body(body).send().await.map_err(|error| {
            StoreError::new(
                "network",
                format!("the Papyrus Store could not be reached: {error}"),
            )
        })?;
        let status = response.status();
        if status == reqwest::StatusCode::PRECONDITION_FAILED {
            #[derive(Deserialize)]
            struct ConflictBody {
                current_revision: Option<String>,
            }
            let bytes = read_bounded_bytes(response, MAX_ERROR_RESPONSE_BYTES)
                .await
                .unwrap_or_default();
            let current_revision = serde_json::from_slice::<ConflictBody>(&bytes)
                .ok()
                .and_then(|b| b.current_revision);
            return Ok(RecordPutResult::Conflict { current_revision });
        }
        if !status.is_success() {
            let retry_after = parse_retry_after(response.headers());
            match read_bounded_bytes(response, MAX_ERROR_RESPONSE_BYTES)
                .await
                .ok()
                .and_then(|raw| serde_json::from_slice::<ErrorBody>(&raw).ok())
            {
                Some(b) => {
                    return Err(StoreError::new(&b.error, b.message).with_retry_after(retry_after));
                }
                None => {
                    return Err(StoreError::new(
                        if status.is_server_error() {
                            "storage_unavailable"
                        } else {
                            "unexpected"
                        },
                        format!("the Papyrus Store answered {status}"),
                    )
                    .with_retry_after(retry_after));
                }
            }
        }
        #[derive(Deserialize)]
        struct PutResp {
            revision: String,
            updated_ms: u64,
        }
        let bytes = read_bounded_bytes(response, MAX_JSON_RESPONSE_BYTES).await?;
        let parsed: PutResp = serde_json::from_slice(&bytes).map_err(|error| {
            StoreError::new(
                "unexpected",
                format!("the Papyrus Store answered unexpectedly: {error}"),
            )
        })?;
        Ok(RecordPutResult::Ok {
            revision: parsed.revision,
            updated_ms: parsed.updated_ms,
        })
    }

    pub async fn delete_vault_record(
        &self,
        session: &VaultSession,
        record_key: &str,
        expected_revision: Option<&str>,
    ) -> StoreResult<()> {
        let record_key = record_key_part(record_key)?;
        let url = self.vault_url(&session.account_id, &format!("records/{record_key}"))?;
        let mut req = self.http.delete(url).bearer_auth(&session.token);
        if let Some(rev) = expected_revision.filter(|r| !r.is_empty()) {
            req = req.header("if-match", format!("\"{}\"", rev.trim_matches('"')));
        }
        match self.send(req).await {
            Ok(_) => Ok(()),
            Err(err) if err.code == "not_found" => Ok(()),
            Err(err) => Err(err),
        }
    }

    pub async fn deletion(
        &self,
        fingerprint: &str,
        account_id: &str,
    ) -> StoreResult<DeletionStatus> {
        let url = self.vault_url(account_id, "deletion")?;
        let token = self.token(fingerprint)?;
        self.json(self.http.get(url).bearer_auth(&token)).await
    }

    pub async fn restore_complete(
        &self,
        account_id: &str,
        nonce: &str,
        signature: &str,
    ) -> StoreResult<VaultSession> {
        self.restore_complete_with_pq(account_id, nonce, signature, None, None)
            .await
    }

    pub async fn restore_complete_v2(
        &self,
        account_id: &str,
        nonce: &str,
        signature: &str,
        pq_signature: &str,
    ) -> StoreResult<VaultSession> {
        self.restore_complete_with_pq(
            account_id,
            nonce,
            signature,
            Some(HYBRID_PQ_ALG),
            Some(pq_signature),
        )
        .await
    }

    async fn restore_complete_with_pq(
        &self,
        account_id: &str,
        nonce: &str,
        signature: &str,
        alg: Option<&str>,
        pq_signature: Option<&str>,
    ) -> StoreResult<VaultSession> {
        #[derive(Deserialize)]
        struct Opened {
            session: String,
            expires_ms: u64,
        }
        let url = self.vault_url(account_id, "restore/complete")?;
        let mut body = json!({"nonce": nonce, "signature": signature});
        if let (Some(alg), Some(pq_sig)) = (alg, pq_signature) {
            body["alg"] = json!(alg);
            body["pq_signature"] = json!(pq_sig);
        }
        let opened: Opened = self.json(self.http.post(url).json(&body)).await?;
        Ok(VaultSession::restore(
            account_id.into(),
            opened.session,
            opened.expires_ms,
        ))
    }

    pub async fn get_key(&self, session: &VaultSession) -> StoreResult<String> {
        #[derive(Deserialize)]
        struct Key {
            wrapped_key: String,
        }
        let url = self.vault_url(&session.account_id, "key")?;
        let key: Key = self
            .retry_read(|| async {
                self.json(self.http.get(url.as_str()).bearer_auth(&session.token))
                    .await
            })
            .await?;
        Ok(key.wrapped_key)
    }

    pub async fn latest_manifest(&self, session: &VaultSession) -> StoreResult<LatestManifest> {
        #[derive(Deserialize)]
        struct Latest {
            generation_id: String,
            created_ms: u64,
            manifest: String,
        }
        let url = self.vault_url(&session.account_id, "manifest/latest")?;
        let latest: Latest = self
            .retry_read(|| async {
                self.json(self.http.get(url.as_str()).bearer_auth(&session.token))
                    .await
            })
            .await?;
        let manifest = URL_SAFE_NO_PAD.decode(&latest.manifest).map_err(|_| {
            StoreError::new("unexpected", "the Papyrus Store answered unexpectedly")
        })?;
        Ok(LatestManifest {
            generation_id: latest.generation_id,
            created_ms: latest.created_ms,
            manifest,
        })
    }

    pub async fn get_chunk(&self, session: &VaultSession, id: &str) -> StoreResult<Vec<u8>> {
        let id = chunk_id_part(id)?;
        let url = self.vault_url(&session.account_id, &format!("chunks/{id}"))?;
        self.retry_read(|| async {
            let response = self
                .send(self.http.get(url.as_str()).bearer_auth(&session.token))
                .await?;
            read_bounded_bytes(response, MAX_CHUNK_RESPONSE_BYTES).await
        })
        .await
    }

    // ---- the Store's catalogue (issue #1697, DET-PAP-420, DET-PAP-422) ----

    /// What the identity may do at the Store: offer documents, review them.
    pub async fn me(&self, fingerprint: &str) -> StoreResult<StoreRole> {
        let token = self.token(fingerprint)?;
        self.retry_read(|| async {
            self.json(self.http.get(self.url("/v1/store/me")).bearer_auth(&token))
                .await
        })
        .await
    }

    /// Listed documents; no token (DD-199).
    pub async fn catalogue(
        &self,
        kind: Option<&str>,
        q: Option<&str>,
        cursor: Option<&str>,
    ) -> StoreResult<serde_json::Value> {
        let mut query: Vec<(&str, &str)> = Vec::new();
        for (name, value) in [("kind", kind), ("q", q), ("cursor", cursor)] {
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                query.push((name, value));
            }
        }
        self.retry_read(|| async {
            self.json(self.http.get(self.url("/v1/store/catalogue")).query(&query))
                .await
        })
        .await
    }

    /// One listed document's public fields; no token.
    pub async fn item(&self, item_id: &str) -> StoreResult<StoreItem> {
        #[derive(Deserialize)]
        struct Answer {
            item: StoreItem,
        }
        let part = path_part(item_id)?;
        let answer: Answer = self
            .retry_read(|| async {
                self.json(self.http.get(self.url(&format!("/v1/store/items/{part}"))))
                    .await
            })
            .await?;
        Ok(answer.item)
    }

    /// An offer's card picture with the identity's token: the owner sees
    /// waiting offers', a publisher their own (DET-PAP-420).
    pub async fn picture_for(&self, fingerprint: &str, item_id: &str) -> StoreResult<Vec<u8>> {
        let token = self.token(fingerprint)?;
        let part = path_part(item_id)?;
        self.retry_read(|| async {
            self.bytes(
                self.http
                    .get(self.url(&format!("/v1/store/items/{part}/picture")))
                    .bearer_auth(&token),
                MAX_PICTURE_RESPONSE_BYTES,
            )
            .await
        })
        .await
    }

    /// One listed document's card picture (PNG); no token.
    pub async fn picture(&self, item_id: &str) -> StoreResult<Vec<u8>> {
        let part = path_part(item_id)?;
        self.retry_read(|| async {
            self.bytes(
                self.http
                    .get(self.url(&format!("/v1/store/items/{part}/picture"))),
                MAX_PICTURE_RESPONSE_BYTES,
            )
            .await
        })
        .await
    }

    /// Offer a published artifact with its card picture (REQ-PAP-416, REQ-PAP-376,
    /// issue #1880). Streams the artifact to `PUT /v1/store/uploads` in 64 KiB
    /// chunks so `sent` follows upload progress, then commits `meta` and the
    /// card picture in a small JSON `POST /v1/store/items` request.
    pub async fn offer(
        &self,
        fingerprint: &str,
        artifact: Vec<u8>,
        picture: Vec<u8>,
        meta: &serde_json::Value,
        sent: std::sync::Arc<std::sync::atomic::AtomicU64>,
    ) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        let length = artifact.len() as u64;
        let pieces: Vec<Result<Vec<u8>, std::io::Error>> = artifact
            .chunks(64 * 1024)
            .map(|piece| Ok(piece.to_vec()))
            .collect();
        let counted = futures::stream::iter(pieces).map(move |piece| {
            if let Ok(piece) = &piece {
                sent.fetch_add(piece.len() as u64, std::sync::atomic::Ordering::Relaxed);
            }
            piece
        });
        let staged: serde_json::Value = self
            .json(
                self.http
                    .put(self.url("/v1/store/uploads"))
                    .bearer_auth(&token)
                    .header(reqwest::header::CONTENT_LENGTH, length)
                    .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                    .body(reqwest::Body::wrap_stream(counted)),
            )
            .await?;
        let upload_id = staged["upload_id"]
            .as_str()
            .ok_or_else(|| StoreError::new("unexpected", "missing upload_id"))?;
        self.json(
            self.http
                .post(self.url("/v1/store/items"))
                .bearer_auth(&token)
                .json(&json!({
                    "upload_id": upload_id,
                    "picture_b64": STANDARD.encode(&picture),
                    "meta": meta,
                })),
        )
        .await
    }

    async fn paginated_items(&self, token: &str, path: &str) -> StoreResult<serde_json::Value> {
        let mut all_items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let page: serde_json::Value = self
                .retry_read(|| async {
                    let mut request = self.http.get(self.url(path)).bearer_auth(token);
                    if let Some(ref value) = cursor {
                        request = request.query(&[("cursor", value.as_str())]);
                    }
                    self.json(request).await
                })
                .await?;
            if let Some(items) = page["items"].as_array() {
                all_items.extend(items.iter().cloned());
            }
            match page["next"].as_str().filter(|s| !s.is_empty()) {
                Some(next) => cursor = Some(next.to_string()),
                None => break,
            }
        }
        Ok(json!({ "items": all_items }))
    }

    /// The identity's own offers with their states and reasons.
    pub async fn mine(&self, fingerprint: &str) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        self.paginated_items(&token, "/v1/store/mine").await
    }

    pub async fn withdraw(
        &self,
        fingerprint: &str,
        item_id: &str,
    ) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .delete(self.url(&format!("/v1/store/items/{}", path_part(item_id)?)))
                .bearer_auth(&token),
        )
        .await
    }

    /// The owner's review queue, oldest first.
    pub async fn review_queue(&self, fingerprint: &str) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        self.paginated_items(&token, "/v1/store/review").await
    }

    /// A waiting or listed offer's artifact, for the owner's sandboxed preview.
    pub async fn review_artifact(&self, fingerprint: &str, item_id: &str) -> StoreResult<Vec<u8>> {
        let token = self.token(fingerprint)?;
        let part = path_part(item_id)?;
        self.retry_read(|| async {
            self.bytes(
                self.http
                    .get(self.url(&format!("/v1/store/review/{part}/artifact")))
                    .bearer_auth(&token),
                MAX_ARTIFACT_RESPONSE_BYTES,
            )
            .await
        })
        .await
    }

    /// The owner's decision; a decline may carry the owner's signed review
    /// of the offer for its publisher (issue #1748, DET-PAP-420).
    pub async fn decide(
        &self,
        fingerprint: &str,
        item_id: &str,
        decision: &str,
        reason: Option<&str>,
        review: Option<&serde_json::Value>,
    ) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        let mut body = json!({ "decision": decision, "reason": reason });
        if let Some(review) = review {
            body["review"] = review.clone();
        }
        self.json(
            self.http
                .post(self.url(&format!("/v1/store/review/{}", path_part(item_id)?)))
                .bearer_auth(&token)
                .json(&body),
        )
        .await
    }

    /// The review that came with a decline of this publisher's offer
    /// (issue #1748): `{review, decided_by}`.
    pub async fn mine_review(
        &self,
        fingerprint: &str,
        item_id: &str,
    ) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        let part = path_part(item_id)?;
        self.retry_read(|| async {
            self.json(
                self.http
                    .get(self.url(&format!("/v1/store/mine/{part}/review")))
                    .bearer_auth(&token),
            )
            .await
        })
        .await
    }

    pub async fn take_down(
        &self,
        fingerprint: &str,
        item_id: &str,
        reason: &str,
    ) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url(&format!(
                    "/v1/store/items/{}/take-down",
                    path_part(item_id)?
                )))
                .bearer_auth(&token)
                .json(&json!({ "reason": reason })),
        )
        .await
    }

    /// Change kind (issue #1749, DET-PAP-420): the owner moves any waiting or
    /// listed offer, a publisher their own; the Store answers `{item}`.
    pub async fn set_kind(
        &self,
        fingerprint: &str,
        item_id: &str,
        kind: &str,
    ) -> StoreResult<serde_json::Value> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url(&format!("/v1/store/items/{}/kind", path_part(item_id)?)))
                .bearer_auth(&token)
                .json(&json!({ "kind": kind })),
        )
        .await
    }

    /// Get a listed document (DD-199): a one-time code, signed with the
    /// identity's key over the exact get message. No device token is needed.
    pub async fn get(&self, identity: &NodeIdentity, item_id: &str) -> StoreResult<Vec<u8>> {
        #[derive(Deserialize)]
        struct Code {
            code: String,
        }
        let id = path_part(item_id)?;
        let fingerprint = identity.fingerprint();
        let code: Code = self
            .retry_read(|| async {
                self.json(
                    self.http
                        .post(self.url(&format!("/v1/store/items/{id}/get/code")))
                        .json(&json!({ "fingerprint": fingerprint })),
                )
                .await
            })
            .await?;
        let pq_public_key_b64 = URL_SAFE_NO_PAD.encode(identity.ml_dsa_65_public_key_bytes());
        let message = get_message_v2(
            &self.origin,
            &fingerprint,
            id,
            &code.code,
            &pq_public_key_b64,
        );
        let signature = identity.sign(message.as_bytes());
        let (_, pq_sig_hex) = identity
            .sign_pq(
                ProofSuite::HybridMlDsa65,
                message.as_bytes(),
                b"papyrus-store-get-v2",
            )
            .map_err(|error| StoreError::new("signing_failed", error.to_string()))?;
        let pq_sig_bytes = papyrus_proof::hex_decode(&pq_sig_hex)
            .map_err(|error| StoreError::new("signing_failed", error.to_string()))?;
        let public_key_b64 = URL_SAFE_NO_PAD.encode(identity.public_key().as_bytes());
        let signature_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        let pq_signature_b64 = URL_SAFE_NO_PAD.encode(pq_sig_bytes);
        self.retry_read(|| async {
            self.bytes(
                self.http
                    .post(self.url(&format!("/v1/store/items/{id}/get")))
                    .json(&json!({
                        "fingerprint": fingerprint,
                        "public_key": public_key_b64,
                        "code": code.code,
                        "signature": signature_b64,
                        "alg": HYBRID_PQ_ALG,
                        "pq_public_key": pq_public_key_b64,
                        "pq_signature": pq_signature_b64,
                    })),
                MAX_ARTIFACT_RESPONSE_BYTES,
            )
            .await
        })
        .await
    }

    async fn bytes(
        &self,
        request: reqwest::RequestBuilder,
        max_bytes: usize,
    ) -> StoreResult<Vec<u8>> {
        let response = self.send(request).await?;
        read_bounded_bytes(response, max_bytes).await
    }

    // ---- Fill-and-return drops (REQ-PAP-451 / REQ-PAP-453, issue #2055) ----

    pub async fn create_drop(
        &self,
        fingerprint: &str,
        request: &CreateDropRequest,
    ) -> StoreResult<RemoteDropInfo> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url("/v1/drops"))
                .bearer_auth(&token)
                .json(request),
        )
        .await
    }

    pub async fn list_drops(&self, fingerprint: &str) -> StoreResult<Vec<RemoteDropInfo>> {
        #[derive(Deserialize)]
        struct DropsList {
            drops: Vec<RemoteDropInfo>,
        }
        let token = self.token(fingerprint)?;
        let list: DropsList = self
            .retry_read(|| async {
                self.json(self.http.get(self.url("/v1/drops")).bearer_auth(&token))
                    .await
            })
            .await?;
        Ok(list.drops)
    }

    pub async fn fetch_drop_return(
        &self,
        fingerprint: &str,
        drop_id: &str,
    ) -> StoreResult<Vec<u8>> {
        let id = path_part(drop_id)?;
        let token = self.token(fingerprint)?;
        self.retry_read(|| async {
            self.bytes(
                self.http
                    .get(self.url(&format!("/v1/drops/{id}/return")))
                    .bearer_auth(&token),
                MAX_ARTIFACT_RESPONSE_BYTES,
            )
            .await
        })
        .await
    }

    pub async fn revoke_drop(&self, fingerprint: &str, drop_id: &str) -> StoreResult<()> {
        let id = path_part(drop_id)?;
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .post(self.url(&format!("/v1/drops/{id}/revoke")))
                .bearer_auth(&token),
        )
        .await?;
        Ok(())
    }

    pub async fn delete_drop(&self, fingerprint: &str, drop_id: &str) -> StoreResult<()> {
        let id = path_part(drop_id)?;
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .delete(self.url(&format!("/v1/drops/{id}")))
                .bearer_auth(&token),
        )
        .await?;
        Ok(())
    }

    // ---- Peer AI API Key Leases (REQ-PAP-462 / REQ-PAP-463, issue #2336) --

    pub async fn create_key_lease(
        &self,
        fingerprint: &str,
        request: &CreateKeyLeaseRequest,
    ) -> StoreResult<RemoteKeyLeaseInfo> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url("/v1/key-leases"))
                .bearer_auth(&token)
                .json(request),
        )
        .await
    }

    pub async fn list_key_leases(&self, fingerprint: &str) -> StoreResult<Vec<RemoteKeyLeaseInfo>> {
        #[derive(Deserialize)]
        struct LeasesList {
            leases: Vec<RemoteKeyLeaseInfo>,
        }
        let token = self.token(fingerprint)?;
        let list: LeasesList = self
            .retry_read(|| async {
                self.json(
                    self.http
                        .get(self.url("/v1/key-leases"))
                        .bearer_auth(&token),
                )
                .await
            })
            .await?;
        Ok(list.leases)
    }

    pub async fn list_received_key_leases(
        &self,
        fingerprint: &str,
    ) -> StoreResult<Vec<RemoteKeyLeaseInfo>> {
        #[derive(Deserialize)]
        struct LeasesList {
            leases: Vec<RemoteKeyLeaseInfo>,
        }
        let token = self.token(fingerprint)?;
        let list: LeasesList = self
            .retry_read(|| async {
                self.json(
                    self.http
                        .get(self.url("/v1/key-leases/received"))
                        .bearer_auth(&token),
                )
                .await
            })
            .await?;
        Ok(list.leases)
    }

    pub async fn revoke_key_lease(
        &self,
        fingerprint: &str,
        lease_id: &str,
    ) -> StoreResult<RemoteKeyLeaseInfo> {
        let id = path_part(lease_id)?;
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url(&format!("/v1/key-leases/{id}/revoke")))
                .bearer_auth(&token),
        )
        .await
    }

    pub async fn revoke_all_key_leases(
        &self,
        fingerprint: &str,
        request: &RevokeAllKeyLeasesRequest,
    ) -> StoreResult<RevokeAllKeyLeasesResponse> {
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url("/v1/key-leases/revoke-all"))
                .bearer_auth(&token)
                .json(request),
        )
        .await
    }

    pub async fn top_up_key_lease(
        &self,
        fingerprint: &str,
        lease_id: &str,
        request: &TopUpKeyLeaseRequest,
    ) -> StoreResult<RemoteKeyLeaseInfo> {
        let id = path_part(lease_id)?;
        let token = self.token(fingerprint)?;
        self.json(
            self.http
                .post(self.url(&format!("/v1/key-leases/{id}/top-up")))
                .bearer_auth(&token)
                .json(request),
        )
        .await
    }

    pub async fn delete_key_lease(&self, fingerprint: &str, lease_id: &str) -> StoreResult<()> {
        let id = path_part(lease_id)?;
        let token = self.token(fingerprint)?;
        self.send(
            self.http
                .delete(self.url(&format!("/v1/key-leases/{id}")))
                .bearer_auth(&token),
        )
        .await?;
        Ok(())
    }

    pub async fn key_lease_info(&self, lease_id: &str) -> StoreResult<RemoteKeyLeaseInfo> {
        let id = path_part(lease_id)?;
        self.retry_read(|| async {
            self.json(
                self.http
                    .get(self.url(&format!("/v1/key-leases/{id}/info"))),
            )
            .await
        })
        .await
    }

    pub async fn key_lease_session(
        &self,
        identity: &NodeIdentity,
        lease_id: &str,
    ) -> StoreResult<KeyLeaseSessionResponse> {
        #[derive(Deserialize)]
        struct Challenge {
            challenge_id: String,
            code: String,
        }
        let id = path_part(lease_id)?;
        let borrower_fp = identity.fingerprint();
        let challenge: Challenge = self
            .json(
                self.http
                    .post(self.url(&format!("/v1/key-leases/{id}/challenge")))
                    .json(&json!({ "borrower_fingerprint": borrower_fp })),
            )
            .await?;
        let pq_public_key_b64 = URL_SAFE_NO_PAD.encode(identity.ml_dsa_65_public_key_bytes());
        let message = format!(
            "papyrus-key-lease-session-v1\n{}\n{}\n{}\n{}\n{}\n{}",
            self.origin, id, borrower_fp, challenge.challenge_id, challenge.code, pq_public_key_b64
        );
        let signature = identity.sign(message.as_bytes());
        let (_, pq_sig_hex) = identity
            .sign_pq(
                ProofSuite::HybridMlDsa65,
                message.as_bytes(),
                b"papyrus-key-lease-session-v1",
            )
            .map_err(|error| StoreError::new("signing_failed", error.to_string()))?;
        let pq_sig_bytes = papyrus_proof::hex_decode(&pq_sig_hex)
            .map_err(|error| StoreError::new("signing_failed", error.to_string()))?;
        let pq_signature_b64 = URL_SAFE_NO_PAD.encode(pq_sig_bytes);
        self.json(
            self.http
                .post(self.url(&format!("/v1/key-leases/{id}/session")))
                .json(&json!({
                    "challenge_id": challenge.challenge_id,
                    "borrower_fingerprint": borrower_fp,
                    "public_key": URL_SAFE_NO_PAD.encode(identity.public_key().as_bytes()),
                    "signature": URL_SAFE_NO_PAD.encode(signature.to_bytes()),
                    "alg": HYBRID_PQ_ALG,
                    "pq_public_key": pq_public_key_b64,
                    "pq_signature": pq_signature_b64,
                })),
        )
        .await
    }

    pub async fn key_lease_checkout(
        &self,
        lease_id: &str,
        lease_token: &str,
    ) -> StoreResult<KeyLeaseCheckoutResponse> {
        let id = path_part(lease_id)?;
        self.json(
            self.http
                .post(self.url(&format!("/v1/key-leases/{id}/checkout")))
                .bearer_auth(lease_token),
        )
        .await
    }

    pub async fn key_lease_report_usage(
        &self,
        lease_id: &str,
        usage_report_token: &str,
        request: &KeyLeaseUsageRequest,
    ) -> StoreResult<KeyLeaseUsageResponse> {
        let id = path_part(lease_id)?;
        self.json(
            self.http
                .post(self.url(&format!("/v1/key-leases/{id}/usage")))
                .bearer_auth(usage_report_token)
                .json(request),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    #[test]
    fn ut_pap_886_the_connect_message_is_the_six_specified_lines() {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-886
        // COUNTEREXAMPLE: the app signs a message the Store does not rebuild byte for byte, so every connect fails or a signature for one origin works at another.
        let message = connect_message_v2(
            "https://store.papyrusapp.net",
            &"ab".repeat(32),
            "challenge-id",
            "challenge-code",
            "pq-pk-b64",
        );
        assert_eq!(
            message.as_bytes(),
            format!(
                "papyrus-store-connect-v2\nhttps://store.papyrusapp.net\n{}\nchallenge-id\nchallenge-code\npq-pk-b64",
                "ab".repeat(32)
            )
            .as_bytes()
        );
        assert!(!message.ends_with('\n'));
    }

    #[test]
    fn ut_pap_886_the_base_address_rule() {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-886
        // COUNTEREXAMPLE: a release build talks to an address from the environment, or a development build accepts plain http to another host.
        assert_eq!(base_from(None, true).unwrap(), PRODUCTION_ORIGIN);
        assert_eq!(base_from(Some(""), true).unwrap(), PRODUCTION_ORIGIN);
        assert_eq!(
            base_from(Some("http://127.0.0.1:8787"), true).unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(
            base_from(Some("http://localhost:9000/"), true).unwrap(),
            "http://localhost:9000"
        );
        assert_eq!(
            base_from(Some("https://papyrus-store-preview.example.dev"), true).unwrap(),
            "https://papyrus-store-preview.example.dev"
        );
        for bad in [
            "ftp://x",
            "http://example.com",
            "http://10.0.0.1",
            "https://x.example/path",
            "not a url",
        ] {
            let error = base_from(Some(bad), true).unwrap_err();
            assert!(error.contains("PAPYRUS_STORE_URL"), "{bad}: {error}");
        }
        // A release build ignores the variable entirely.
        assert_eq!(
            base_from(Some("http://127.0.0.1:8787"), false).unwrap(),
            PRODUCTION_ORIGIN
        );
        assert_eq!(
            base_from(Some("ftp://x"), false).unwrap(),
            PRODUCTION_ORIGIN
        );
    }

    #[test]
    fn ut_pap_895_the_test_key_rule_and_retrying_a_limit() {
        // CONFORMANCE: REQ-PAP-376 / UT-PAP-895
        // COUNTEREXAMPLE: a release build reads or sends a test key, or the Store's limit fails a backup outright.
        assert_eq!(
            test_key_from(Some("preview-key"), true).as_deref(),
            Some("preview-key")
        );
        assert_eq!(test_key_from(Some("  "), true), None);
        assert_eq!(test_key_from(None, true), None);
        assert_eq!(test_key_from(Some("preview-key"), false), None);
        let limited = StoreError::new("too_many_requests", "Too many requests");
        assert!(limited.retryable());
        assert!(!StoreError::new("vault_not_open", "not open").retryable());
        let client = StoreClient::with_origin("https://store.example")
            .with_test_key(Some("preview-key".into()));
        assert!(!format!("{client:?}").contains("preview-key"));
        // Retry-After header parsing & jittered retry_delay bounds (#1883).
        let mut hdrs = reqwest::header::HeaderMap::new();
        hdrs.insert(reqwest::header::RETRY_AFTER, "7".parse().unwrap());
        assert_eq!(parse_retry_after(&hdrs), Some(Duration::from_secs(7)));
        hdrs.insert(reqwest::header::RETRY_AFTER, "999".parse().unwrap());
        assert_eq!(parse_retry_after(&hdrs), Some(Duration::from_secs(60)));
        hdrs.insert(reqwest::header::RETRY_AFTER, "0".parse().unwrap());
        assert_eq!(parse_retry_after(&hdrs), None);
        let base = Duration::from_secs(2);
        let mut distinct = std::collections::HashSet::new();
        for _ in 0..32 {
            let d = retry_delay(base, Some(Duration::from_secs(4)));
            assert!(
                d >= Duration::from_secs(4) && d <= Duration::from_secs(6),
                "got {d:?}"
            );
            distinct.insert(d.as_millis());
        }
        assert!(distinct.len() > 1, "retry_delay includes random jitter");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_895_connect_sends_the_test_key_and_an_unlisted_identity_is_refused() {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-895
        // COUNTEREXAMPLE: the test key is not sent, a client without one sends a header, or an unlisted identity is connected.
        let fake = crate::library_vault::fake_store::FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        let fingerprint = identity.fingerprint();
        let plain = StoreClient::with_origin(&fake.origin);
        let error = plain.connect(&identity, "this computer").await.unwrap_err();
        assert_eq!(error.code, "vault_not_open");
        assert_eq!(plain.device_token(&fingerprint).unwrap(), None);
        fake.allow(&fingerprint, 1 << 20);
        let keyed =
            StoreClient::with_origin(&fake.origin).with_test_key(Some("preview-key".into()));
        keyed.connect(&identity, "this computer").await.unwrap();
        assert_eq!(
            fake.state.lock().unwrap().test_keys,
            vec![None, Some("preview-key".to_string())]
        );
        keyed.disconnect(&fingerprint).await.unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_886_connect_keeps_the_token_only_in_the_secret_store_and_disconnect_revokes_it()
    {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-886
        // COUNTEREXAMPLE: the token is kept in clear outside the secret store, shows in Debug output, or stays valid at the Store after disconnect.
        let fake = crate::library_vault::fake_store::FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        let fingerprint = identity.fingerprint();
        let client = StoreClient::with_origin(&fake.origin);
        assert_eq!(
            client.token_account(&fingerprint),
            format!("{} {fingerprint}", fake.origin)
        );
        fake.allow(&fingerprint, 1 << 20);
        client.connect(&identity, "this computer").await.unwrap();
        let token = secrets::get_item(secrets::STORE_SERVICE, &client.token_account(&fingerprint))
            .unwrap()
            .expect("the token is in the secret store");
        let digest = crate::library_vault::chunks::hex(&sha2::Sha256::digest(token.as_bytes()));
        {
            let state = fake.state.lock().unwrap();
            assert_eq!(
                state.tokens.get(&digest),
                Some(&(fingerprint.clone(), false))
            );
        }
        assert!(!format!("{client:?}").contains(&token));
        // A Vault session the token opened ends when the identity disconnects.
        client
            .create_vault(&fingerprint, "AAAAAAAAAAAAAAAAAAAAAA", "access", "{}")
            .await
            .unwrap();
        let session = client.open_session(&fingerprint).await.unwrap();
        assert!(!format!("{session:?}").contains(&session.token));
        client.disconnect(&fingerprint).await.unwrap();
        assert_eq!(
            secrets::get_item(secrets::STORE_SERVICE, &client.token_account(&fingerprint)).unwrap(),
            None
        );
        assert_eq!(
            fake.state.lock().unwrap().tokens.get(&digest),
            Some(&(fingerprint.clone(), true))
        );
        assert_eq!(
            client.status(&session).await.unwrap_err().code,
            "unauthorized"
        );
        assert_eq!(
            client.open_session(&fingerprint).await.unwrap_err().code,
            "not_connected"
        );
    }

    #[test]
    fn ut_pap_886_secret_store_items_are_limited_to_the_two_services() {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-886
        // COUNTEREXAMPLE: the item functions write under an arbitrary service, so a caller could overwrite another application's secret.
        assert_eq!(
            secrets::set_item("Some Other App", "a", "b").unwrap_err(),
            "unknown secret-store service"
        );
        assert_eq!(
            secrets::get_item("Some Other App", "a").unwrap_err(),
            "unknown secret-store service"
        );
        assert_eq!(
            secrets::delete_item("ch.manfredm.papyrus.llm-provider-keys", "a").unwrap_err(),
            "unknown secret-store service"
        );
    }

    // ---- issue #1697: the Store's catalogue (UT-PAP-1040) -----------------

    /// A published artifact of `identity`, made by the app's own ledger.
    fn published(dir: &std::path::Path, identity: &NodeIdentity, body: &str) -> Vec<u8> {
        let ledger = crate::ledger::Ledger::new(dir.join("ledger.jsonl"));
        let canonical = format!(
            "<!doctype html><html><head><title>Offer &amp; terms</title></head>\n<body data-papyrus-body><div data-papyrus-share-banner>Drafted with Papyrus</div>{body}</body>\n</html>\n"
        );
        let entry = ledger
            .record(
                identity,
                "doc-store",
                canonical.as_bytes(),
                "2026-11-23T12:00:00Z".into(),
            )
            .unwrap();
        crate::ledger::proof::embed(&canonical, &entry)
            .unwrap()
            .into_bytes()
    }

    #[test]
    fn ut_pap_1040_the_get_message_and_listing_ids_are_exact() {
        // CONFORMANCE: REQ-PAP-418 / UT-PAP-1040
        // COUNTEREXAMPLE: the app signs a get message the Store does not rebuild byte for byte, or a listing id with a slash or dot reaches a Store path.
        assert_eq!(
            get_message_v2(
                "https://store.papyrusapp.net",
                &"ab".repeat(32),
                "abcdefghijklmnopqrstuv",
                "nonce.123.mac",
                "pq-pk-b64",
            ),
            format!(
                "papyrus-store-get-v2\nhttps://store.papyrusapp.net\n{}\nabcdefghijklmnopqrstuv\nnonce.123.mac\npq-pk-b64",
                "ab".repeat(32)
            )
        );
        assert_eq!(
            path_part("abcdefghijklmnopqrstu_").unwrap(),
            "abcdefghijklmnopqrstu_"
        );
        for bad in [
            "",
            "abc",
            "abcdefghijklmnopqrstu/",
            "../abcdefghijklmnopqrs",
            "abcdefghijklmnopqrstuvw",
        ] {
            assert_eq!(path_part(bad).unwrap_err().code, "not_found", "{bad}");
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_1040_offer_review_list_and_signed_get_through_the_client() {
        // CONFORMANCE: REQ-PAP-418 / UT-PAP-1040
        // COUNTEREXAMPLE: an offer sends other bytes than the chosen version or misses a field, the progress never reaches the whole, a get is not signed by the identity, or a waiting document can be got.
        let fake = crate::library_vault::fake_store::FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let key = |name: &str| {
            let home = dir.path().join(name);
            std::fs::create_dir_all(&home).unwrap();
            NodeIdentity::load_or_generate(&home.join("node.key")).unwrap()
        };
        let (publisher, owner, reader) = (key("publisher"), key("owner"), key("reader"));
        let client = StoreClient::with_origin(&fake.origin);
        // Not invited: no connection; then a publisher and the owner connect.
        assert_eq!(
            client
                .connect(&publisher, "Papyrus")
                .await
                .unwrap_err()
                .code,
            "vault_not_open"
        );
        fake.allow_publisher(&publisher.fingerprint());
        fake.set_owner(&owner.fingerprint());
        client.connect(&publisher, "Papyrus").await.unwrap();
        client.connect(&owner, "Papyrus").await.unwrap();
        assert_eq!(
            client.me(&publisher.fingerprint()).await.unwrap(),
            StoreRole {
                fingerprint: publisher.fingerprint(),
                publisher: true,
                owner: false
            }
        );
        assert_eq!(
            client.me(&owner.fingerprint()).await.unwrap(),
            StoreRole {
                fingerprint: owner.fingerprint(),
                publisher: false,
                owner: true
            }
        );
        assert_eq!(
            client.me(&reader.fingerprint()).await.unwrap_err().code,
            "not_connected",
            "no token, no request"
        );

        // Offer: the exact artifact, the picture and every field; progress reaches the whole.
        let artifact = published(
            &dir.path().join("publisher"),
            &publisher,
            &format!("<p>{}</p>", "scope ".repeat(30_000)),
        );
        let picture = vec![0x89, 0x50, 0x4e, 0x47, 1, 2, 3];
        let meta = json!({"kind": "templates", "summary": "One sentence.", "description": "About it.", "author_name": "Lena", "rights": true});
        let sent = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let offered = client
            .offer(
                &publisher.fingerprint(),
                artifact.clone(),
                picture.clone(),
                &meta,
                sent.clone(),
            )
            .await
            .unwrap();
        let id = offered["item"]["item_id"].as_str().unwrap().to_string();
        assert_eq!(
            sent.load(std::sync::atomic::Ordering::Relaxed),
            artifact.len() as u64,
            "the whole artifact was counted"
        );
        {
            let state = fake.state.lock().unwrap();
            assert_eq!(state.offers.len(), 1);
            assert_eq!(state.offers[0].0, meta, "every field as given");
            assert_eq!(state.offers[0].1, artifact, "the exact signed bytes");
            assert_eq!(state.offers[0].2, picture);
        }
        assert_eq!(
            client.mine(&publisher.fingerprint()).await.unwrap()["items"][0]["state"],
            "in_review"
        );

        // Waiting: not public, not gettable; only the owner reviews.
        assert_eq!(client.item(&id).await.unwrap_err().code, "not_found");
        assert_eq!(
            client.get(&reader, &id).await.unwrap_err().code,
            "not_found"
        );
        assert_eq!(
            client
                .review_queue(&publisher.fingerprint())
                .await
                .unwrap_err()
                .code,
            "not_owner"
        );
        assert_eq!(
            client.review_queue(&owner.fingerprint()).await.unwrap()["items"][0]["item_id"],
            id.as_str()
        );
        assert_eq!(
            client
                .review_artifact(&owner.fingerprint(), &id)
                .await
                .unwrap(),
            artifact
        );
        assert_eq!(
            client.picture_for(&owner.fingerprint(), &id).await.unwrap(),
            picture,
            "the owner sees a waiting offer's picture"
        );
        assert_eq!(
            client.picture(&id).await.unwrap_err().code,
            "not_found",
            "but nobody without a token"
        );
        assert_eq!(
            client
                .decide(&owner.fingerprint(), &id, "approve", None, None)
                .await
                .unwrap()["item"]["state"],
            "listed"
        );

        // Listed: public fields, picture, and a get signed by the reader returns the exact bytes.
        let item = client.item(&id).await.unwrap();
        assert_eq!(
            (
                item.title.as_str(),
                item.author_fingerprint.as_str(),
                item.kind.as_str()
            ),
            (
                "Offer & terms",
                publisher.fingerprint().as_str(),
                "templates"
            )
        );
        assert_eq!(item.size_bytes, artifact.len() as u64);
        assert_eq!(client.picture(&id).await.unwrap(), picture);
        assert_eq!(
            client.catalogue(None, None, None).await.unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            client.get(&reader, &id).await.unwrap(),
            artifact,
            "the exact signed bytes"
        );
        assert_eq!(
            fake.state.lock().unwrap().gets,
            vec![(reader.fingerprint(), id.clone())],
            "signed by the reader's own key"
        );

        // Taken down: gone from the catalogue and from Get.
        client
            .take_down(&owner.fingerprint(), &id, "Names a client.")
            .await
            .unwrap();
        assert_eq!(
            client.get(&reader, &id).await.unwrap_err().code,
            "not_found"
        );
        assert!(client.catalogue(None, None, None).await.unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty());
        client.disconnect(&publisher.fingerprint()).await.unwrap();
        client.disconnect(&owner.fingerprint()).await.unwrap();
    }

    #[tokio::test]
    async fn ut_pap_1040_bounded_reads_disambiguated_authors_and_dismissed_reviews() {
        // CONFORMANCE: REQ-PAP-415 / UT-PAP-1040
        // COUNTEREXAMPLE: StoreClient buffers unbounded response bytes without
        // rejecting with too_large, colliding or 100-char Store author names fail
        // after import, or rejecting a received Store decline review allows
        // accept_store_received to resurrect it on the next store_mine poll.
        let dir = tempfile::tempdir().unwrap();
        let key = |name: &str| {
            let home = dir.path().join(name);
            std::fs::create_dir_all(&home).unwrap();
            NodeIdentity::load_or_generate(&home.join("node.key")).unwrap()
        };
        let (author_a, author_b, owner) = (key("a"), key("b"), key("owner"));
        let art_a = published(
            &dir.path().join("a"),
            &author_a,
            "<p data-papyrus-anchor=\"0123456789abcdef\">Passage one</p>",
        );
        let art_b = published(&dir.path().join("b"), &author_b, "<p>Other</p>");

        // 1. AuthorStore::remember_disambiguated handles 100-char names and colliding names.
        let authors = crate::authors::AuthorStore::new(&dir.path().join("recipient"));
        let long_name = "L".repeat(100);
        let view_long = authors
            .remember_disambiguated(&art_a, &long_name, None)
            .unwrap();
        assert_eq!(view_long.label.chars().count(), 80);

        let authors_collide = crate::authors::AuthorStore::new(&dir.path().join("recipient-2"));
        let first = authors_collide
            .remember_disambiguated(&art_a, "Alex", None)
            .unwrap();
        assert_eq!(first.label, "Alex");
        let second = authors_collide
            .remember_disambiguated(&art_b, "alex", None)
            .unwrap();
        assert_eq!(
            second.label,
            format!("alex ({})", &author_b.fingerprint()[..8])
        );

        // 2. ReviewStore::accept_store_received does not resurrect a discarded review.
        let entry_a = crate::ledger::proof::verify_presented(&art_a)
            .entry
            .unwrap();
        let pub_root = dir.path().join("pub-profile");
        let pub_dir = pub_root
            .join("documents")
            .join(&entry_a.document_id)
            .join("published");
        std::fs::create_dir_all(&pub_dir).unwrap();
        std::fs::write(
            pub_dir.join(format!("{}.html", entry_a.display_version())),
            &art_a,
        )
        .unwrap();
        let reviews = crate::reviews::ReviewStore::new(&pub_root).unwrap();
        let payload = crate::reviews::ReviewEnvelopePayload {
            schema: crate::reviews::REVIEW_SCHEMA,
            protocol: crate::reviews::REVIEW_PROTOCOL.into(),
            envelope_id: "0123456789abcdef0123456789abcdef".into(),
            recipient: author_a.fingerprint(),
            source: crate::reviews::ReviewSource {
                author: author_a.fingerprint(),
                document_id: entry_a.document_id.clone(),
                version: entry_a.display_version(),
                content_hash: entry_a.content_hash.clone(),
            },
            commenter: owner.fingerprint(),
            endpoint: owner.fingerprint(),
            comments: vec![crate::reviews::EnvelopeComment {
                comment_id: "fedcba9876543210fedcba9876543210".into(),
                target: crate::reviews::ReviewTarget {
                    anchor: "0123456789abcdef".into(),
                    content_digest: sha2::Sha256::digest(b"Passage one")
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect(),
                    context: "Passage one".into(),
                },
                text: "Clarify scope.".into(),
            }],
            created_at: "2026-11-30T10:00:00Z".into(),
        };
        let signed = crate::reviews::SignedReviewEnvelope::sign(payload, &owner).unwrap();
        let encoded = signed.encode().unwrap();
        assert!(reviews
            .accept_store_received(&encoded, &owner.fingerprint(), &author_a.fingerprint())
            .unwrap());
        assert_eq!(reviews.list_received().unwrap().len(), 1);
        reviews
            .reject_received("0123456789abcdef0123456789abcdef")
            .unwrap();
        assert!(reviews.list_received().unwrap().is_empty());
        assert!(
            !reviews
                .accept_store_received(&encoded, &owner.fingerprint(), &author_a.fingerprint())
                .unwrap(),
            "discarded Store decline review must stay dismissed"
        );
        assert!(reviews.list_received().unwrap().is_empty());

        // 3. StoreClient::picture rejects responses exceeding MAX_PICTURE_RESPONSE_BYTES (2 MiB).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/v1/store/items/{id}/picture",
            axum::routing::get(|| async { vec![0x89u8; MAX_PICTURE_RESPONSE_BYTES + 1024] }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let oversized_client = StoreClient::with_origin(&format!("http://{addr}"));
        let err = oversized_client
            .picture("abcdefghijklmnopqrstuv")
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(err.code, "too_large");

        // 4. StoreClient::mine and StoreClient::review_queue follow paginated `next` cursors.
        let pg_dir = tempfile::tempdir().unwrap();
        let pg_id = NodeIdentity::load_or_generate(&pg_dir.path().join("pg.key")).unwrap();
        let pg_fp = pg_id.fingerprint();
        let pg_tok = "tok_pg_0123456789abcdefghijklmnopqrstuvwxyz";
        let pg_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pg_addr = pg_listener.local_addr().unwrap();
        let pg_app = axum::Router::new()
            .route(
                "/v1/store/mine",
                axum::routing::get(|axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    match q.get("cursor").map(String::as_str) {
                        None => axum::Json(json!({"items": [{"item_id": "a"}, {"item_id": "b"}], "next": "p2"})),
                        Some(_) => axum::Json(json!({"items": [{"item_id": "c"}], "next": null})),
                    }
                }),
            )
            .route(
                "/v1/store/review",
                axum::routing::get(|axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    match q.get("cursor").map(String::as_str) {
                        None => axum::Json(json!({"items": [{"item_id": "r1"}], "next": "c2"})),
                        Some(_) => axum::Json(json!({"items": [{"item_id": "r2"}], "next": null})),
                    }
                }),
            );
        let pg_server = tokio::spawn(async move {
            let _ = axum::serve(pg_listener, pg_app).await;
        });
        let pg_origin = format!("http://{pg_addr}");
        let pg_client = StoreClient::with_origin(&pg_origin);
        crate::secrets::set_item(
            crate::secrets::STORE_SERVICE,
            &pg_client.token_account(&pg_fp),
            pg_tok,
        )
        .unwrap();
        let mine_all = pg_client.mine(&pg_fp).await.unwrap();
        assert_eq!(mine_all["items"].as_array().unwrap().len(), 3);
        let review_all = pg_client.review_queue(&pg_fp).await.unwrap();
        assert_eq!(review_all["items"].as_array().unwrap().len(), 2);
        pg_server.abort();
        let _ = crate::secrets::delete_item(
            crate::secrets::STORE_SERVICE,
            &pg_client.token_account(&pg_fp),
        );
    }

    #[tokio::test]
    async fn ut_pap_1040_vault_and_pairing_path_args_are_validated_before_request() {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-1040
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1040
        // COUNTEREXAMPLE: malformed account_id, chunk id, record_key, short_code, pair_id, or device_id injects path segments, query strings, or traversal sequences into StoreClient URLs and issues a request instead of failing client-side with bad_request and zero TCP connections.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepts_bg = accepts.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                accepts_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut req = [0u8; 4096];
                let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut req).await;
                let _ = tokio::io::AsyncWriteExt::write_all(
                    &mut sock,
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
                )
                .await;
                let _ = tokio::io::AsyncWriteExt::shutdown(&mut sock).await;
            }
        });
        let client = StoreClient::with_origin(&format!("http://{addr}"));
        let good_id = "acct000000000000000001";
        let good_session = VaultSession::restore(good_id.into(), "tok".into(), u64::MAX);
        let good_chunk = "a".repeat(64);
        let bad_fp = "f".repeat(64);

        for bad_account in [
            "../admin",
            "short",
            "acct?x=1",
            "acct#frag",
            "acct00000000000000000!",
        ] {
            let bad_session = VaultSession::restore(bad_account.into(), "tok".into(), u64::MAX);
            for (label, err) in [
                ("status", client.status(&bad_session).await.unwrap_err()),
                (
                    "claim_writer",
                    client.claim_writer(&bad_session).await.unwrap_err(),
                ),
                (
                    "missing",
                    client
                        .missing(&bad_session, std::slice::from_ref(&good_chunk))
                        .await
                        .unwrap_err(),
                ),
                (
                    "put_chunk",
                    client
                        .put_chunk(&bad_session, &good_chunk, vec![1])
                        .await
                        .unwrap_err(),
                ),
                (
                    "commit",
                    client
                        .commit(
                            &bad_session,
                            good_id,
                            b"{}",
                            std::slice::from_ref(&good_chunk),
                        )
                        .await
                        .unwrap_err(),
                ),
                (
                    "change_recovery",
                    client
                        .change_recovery(&bad_session, "pk", "wk")
                        .await
                        .unwrap_err(),
                ),
                (
                    "delete_vault",
                    client.delete_vault(&bad_session).await.unwrap_err(),
                ),
                (
                    "list_vault_records",
                    client
                        .list_vault_records(&bad_session, 0, None)
                        .await
                        .unwrap_err(),
                ),
                (
                    "get_vault_record",
                    client
                        .get_vault_record(&bad_session, "index")
                        .await
                        .unwrap_err(),
                ),
                (
                    "put_vault_record",
                    client
                        .put_vault_record(&bad_session, "index", vec![1], None)
                        .await
                        .unwrap_err(),
                ),
                (
                    "delete_vault_record",
                    client
                        .delete_vault_record(&bad_session, "index", None)
                        .await
                        .unwrap_err(),
                ),
                (
                    "deletion",
                    client.deletion(&bad_fp, bad_account).await.unwrap_err(),
                ),
                (
                    "restore_complete",
                    client
                        .restore_complete(bad_account, "nonce", "sig")
                        .await
                        .unwrap_err(),
                ),
                ("get_key", client.get_key(&bad_session).await.unwrap_err()),
                (
                    "latest_manifest",
                    client.latest_manifest(&bad_session).await.unwrap_err(),
                ),
                (
                    "get_chunk",
                    client
                        .get_chunk(&bad_session, &good_chunk)
                        .await
                        .unwrap_err(),
                ),
            ] {
                assert_eq!(
                    err.code, "bad_request",
                    "{label} accepted malformed account_id {bad_account:?}: {err:?}"
                );
            }
        }

        for bad_chunk in [
            "../evil",
            &"A".repeat(64),
            &"a".repeat(63),
            &"g".repeat(64),
            "a?x=1",
        ] {
            assert_eq!(
                client
                    .put_chunk(&good_session, bad_chunk, vec![1])
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "put_chunk {bad_chunk:?}"
            );
            assert_eq!(
                client
                    .get_chunk(&good_session, bad_chunk)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "get_chunk {bad_chunk:?}"
            );
        }

        for bad_key in [
            "../secret",
            "doc/../x",
            "doc/doc-1/asset/.",
            "doc/doc-1/asset/..",
            "unknown",
            "doc/DOC/body",
            "doc/doc-1/body?x=1",
        ] {
            assert_eq!(
                client
                    .get_vault_record(&good_session, bad_key)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "get_vault_record {bad_key:?}"
            );
            assert_eq!(
                client
                    .put_vault_record(&good_session, bad_key, vec![1], None)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "put_vault_record {bad_key:?}"
            );
            assert_eq!(
                client
                    .delete_vault_record(&good_session, bad_key, None)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "delete_vault_record {bad_key:?}"
            );
        }

        for bad_code in ["../evil", "ABCD-123", "01OI-2345", "ABCD1234", "AB?C-2345"] {
            assert_eq!(
                client
                    .lookup_pairing_by_code(&bad_fp, bad_code)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "lookup_pairing_by_code {bad_code:?}"
            );
        }

        for bad_pair in ["../evil", "short", "pair00000000000000000?", "pair#1"] {
            assert_eq!(
                client
                    .get_pairing_sas_status(&bad_fp, bad_pair)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "get_pairing_sas_status {bad_pair:?}"
            );
        }

        for bad_device in [
            "../evil",
            "0123456789abcdef0",
            "0123456789abcdeg",
            "0123456789abcde",
        ] {
            assert_eq!(
                client
                    .revoke_vault_device(&bad_fp, bad_device)
                    .await
                    .unwrap_err()
                    .code,
                "bad_request",
                "revoke_vault_device {bad_device:?}"
            );
        }

        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "malformed path arguments must never trigger an HTTP/TCP request"
        );
        for key in [
            "index",
            "folders",
            "doc/0123456789abcdef/meta",
            "doc/doc-1/asset/cover.png",
        ] {
            assert_eq!(record_key_part(key).unwrap(), key);
        }
        assert_eq!(vault_id_part(good_id, "account_id").unwrap(), good_id);
        assert_eq!(chunk_id_part(&good_chunk).unwrap(), good_chunk);
        assert_eq!(
            device_id_part("0123456789abcdef").unwrap(),
            "0123456789abcdef"
        );
        assert_eq!(short_code_part(" ab34-cd56 ").unwrap(), "AB34-CD56");
        assert_eq!(
            client.get_chunk(&good_session, &good_chunk).await.unwrap(),
            b"{}"
        );
        assert_eq!(accepts.load(std::sync::atomic::Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn ut_pap_1040_retries_429_and_503_on_store_and_restore_reads() {
        // CONFORMANCE: REQ-PAP-376 / UT-PAP-1040
        // CONFORMANCE: REQ-PAP-418 / UT-PAP-1040
        // COUNTEREXAMPLE: Store reads (catalogue, item, picture, get) or Vault restore reads fail immediately on transient 429/503 instead of retrying with jitter.
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_cat = calls.clone();
        let calls_chunk = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new()
            .route(
                "/v1/store/catalogue",
                axum::routing::get(move || {
                    let c = calls_cat.clone();
                    async move {
                        let n = c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if n < 2 {
                            (
                                axum::http::StatusCode::TOO_MANY_REQUESTS,
                                [("retry-after", "1")],
                                axum::Json(
                                    json!({"error": "too_many_requests", "message": "wait"}),
                                ),
                            )
                                .into_response()
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({"items": [], "next": null})),
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/v1/vaults/{account}/chunks/{id}",
                axum::routing::get(move || {
                    let c = calls_chunk.clone();
                    async move {
                        let n = c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if n == 0 {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                axum::Json(
                                    json!({"error": "storage_unavailable", "message": "busy"}),
                                ),
                            )
                                .into_response()
                        } else {
                            (axum::http::StatusCode::OK, vec![1u8, 2, 3, 4]).into_response()
                        }
                    }
                }),
            );
        use axum::response::IntoResponse;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = StoreClient::with_origin(&format!("http://{addr}"));
        let cat = client.catalogue(None, None, None).await.unwrap();
        assert_eq!(cat["items"], json!([]));
        assert_eq!(calls.swap(0, std::sync::atomic::Ordering::SeqCst), 3);

        let session =
            VaultSession::restore("acct000000000000000001".into(), "tok".into(), u64::MAX);
        let chunk = client.get_chunk(&session, &"00".repeat(32)).await.unwrap();
        assert_eq!(chunk, vec![1, 2, 3, 4]);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn ut_pap_1040_store_client_refuses_redirects_without_forwarding_test_key() {
        // CONFORMANCE: REQ-PAP-417 / UT-PAP-1040
        // COUNTEREXAMPLE: StoreClient follows a 302 redirect from the Store origin,
        // forwarding x-papyrus-test-key or connecting to an unintended target host.
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let trap_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let trap_addr = trap_listener.local_addr().unwrap();
        let trap_hits = Arc::new(AtomicUsize::new(0));
        let trap_hits_srv = trap_hits.clone();
        let trap_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = trap_listener.accept().await {
                trap_hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .await;
            }
        });

        let redirect_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redirect_addr = redirect_listener.local_addr().unwrap();
        let redirect_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = redirect_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{trap_addr}/steal\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = sock.write_all(response.as_bytes()).await;
            }
        });

        let client = StoreClient::with_origin(&format!("http://{redirect_addr}"))
            .with_test_key(Some("secret-test-key".into()));
        let result = client.catalogue(None, None, None).await;
        assert!(
            result.is_err(),
            "StoreClient must refuse HTTP 302 redirects: {result:?}"
        );
        assert_eq!(
            trap_hits.load(Ordering::SeqCst),
            0,
            "redirect target must never be contacted"
        );
        redirect_task.abort();
        trap_task.abort();
    }
}
