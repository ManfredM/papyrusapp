//! OpenAI "Sign in with ChatGPT" (Plan Usage) OAuth session manager.
//!
//! REQ-PAP-474 / SYS-PAP-271 / DET-PAP-498 (issue #2433).
//!
//! Live-verified Phase 0 contract:
//! - OIDC discovery: `https://auth.openai.com/.well-known/openid-configuration`
//! - First sign-in uses `client_id=dynamic_agent_client`, `agent_name_hint=Papyrus`,
//!   and persistent `ext_agent_host_id` (`urn:uuid:<uuid>`).
//! - Callback returns an issued `oaiapp_*` `client_id`, `code`, `iss`, `scope`, `state`.
//! - Subsequent flows reuse the issued `client_id` and omit `agent_name_hint`.
//! - Token exchange/refresh return `access_token`, rotating `refresh_token`,
//!   `expires_in`, optional `earliest_refresh_at`, and `id_token`.
//! - `PAPYRUS_OPENAI_OAUTH_SESSION` and `PAPYRUS_OPENAI_OAUTH_HOST` remain strictly
//!   outside `secrets::PROVIDER_KEYS` so Vault sync, Peer AI Key Lending, and
//!   DropBox AI Token Leases never touch or delegate personal ChatGPT tokens.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use zeroize::{Zeroize, Zeroizing};

pub const DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
pub const RESOURCE_URL: &str = "https://api.openai.com/v1";
pub const GLOBAL_API_ORIGIN: &str = "https://api.openai.com";
pub const SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
pub const AGENT_NAME_HINT: &str = "Papyrus";
pub const SESSION_ACCOUNT: &str = "PAPYRUS_OPENAI_OAUTH_SESSION";
pub const HOST_ACCOUNT: &str = "PAPYRUS_OPENAI_OAUTH_HOST";
pub const PREFERENCE_AUTH_MODE: &str = "papyrus-openai-auth-mode";
const CALLBACK_PATH: &str = "/callback";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const REFRESH_MARGIN_SECS: u64 = 60;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Active authentication mode for the OpenAI provider (REQ-PAP-474).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiAuthMode {
    ApiKey,
    ChatGptOAuth,
}

impl OpenAiAuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::ChatGptOAuth => "chatgpt_oauth",
        }
    }

    pub fn parse(raw: Option<&str>) -> Result<Option<Self>, String> {
        match raw.map(str::trim) {
            None | Some("") => Ok(None),
            Some("api_key") => Ok(Some(Self::ApiKey)),
            Some("chatgpt_oauth") => Ok(Some(Self::ChatGptOAuth)),
            Some(_) => {
                Err("Unknown OpenAI authentication mode; use 'api_key' or 'chatgpt_oauth'.".into())
            }
        }
    }

    /// Resolve effective mode without silently falling back from an explicit choice.
    pub fn resolve(preference: Option<Self>, has_api_key: bool, has_oauth: bool) -> Self {
        match preference {
            Some(mode) => mode,
            None if has_api_key => Self::ApiKey,
            None if has_oauth => Self::ChatGptOAuth,
            None => Self::ApiKey,
        }
    }
}

pub(crate) fn selected_auth_mode(
    store: &crate::ui_preferences::UiPreferenceStore,
) -> Option<OpenAiAuthMode> {
    let raw = store.all().ok()?.remove(PREFERENCE_AUTH_MODE);
    OpenAiAuthMode::parse(raw.as_deref()).ok().flatten()
}

/// Pluggable secret storage for the OpenAI OAuth session and host record.
pub trait OAuthSecretStore: Send + Sync {
    fn get(&self, account: &str) -> Option<String>;
    fn set(&self, account: &str, value: &str) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;
}

struct OsSecretStore;
impl OAuthSecretStore for OsSecretStore {
    fn get(&self, account: &str) -> Option<String> {
        crate::secrets::get(account)
    }
    fn set(&self, account: &str, value: &str) -> Result<(), String> {
        crate::secrets::set_named(account, value)
    }
    fn delete(&self, account: &str) -> Result<(), String> {
        crate::secrets::delete_named(account)
    }
}

#[cfg(any(test, debug_assertions))]
pub struct MemorySecretStore {
    values: Mutex<BTreeMap<String, String>>,
}

#[cfg(any(test, debug_assertions))]
impl MemorySecretStore {
    pub fn new() -> Self {
        Self {
            values: Mutex::new(BTreeMap::new()),
        }
    }
}

#[cfg(any(test, debug_assertions))]
impl Default for MemorySecretStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, debug_assertions))]
impl OAuthSecretStore for MemorySecretStore {
    fn get(&self, account: &str) -> Option<String> {
        self.values
            .lock()
            .expect("oauth memory store")
            .get(account)
            .cloned()
    }
    fn set(&self, account: &str, value: &str) -> Result<(), String> {
        self.values
            .lock()
            .expect("oauth memory store")
            .insert(account.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, account: &str) -> Result<(), String> {
        self.values
            .lock()
            .expect("oauth memory store")
            .remove(account);
        Ok(())
    }
}

#[cfg(debug_assertions)]
struct FileTestSecretStore {
    path: std::path::PathBuf,
    gate: Mutex<()>,
}

#[cfg(debug_assertions)]
impl FileTestSecretStore {
    fn read_map(&self) -> BTreeMap<String, String> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write_map(&self, map: &BTreeMap<String, String>) -> Result<(), String> {
        let bytes = serde_json::to_vec(map).map_err(|e| e.to_string())?;
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        crate::identities::atomic_write_owner_only(&self.path, &bytes).map_err(|e| e.to_string())
    }
}

#[cfg(debug_assertions)]
impl OAuthSecretStore for FileTestSecretStore {
    fn get(&self, account: &str) -> Option<String> {
        let _g = self.gate.lock().expect("oauth file test store");
        self.read_map().remove(account)
    }
    fn set(&self, account: &str, value: &str) -> Result<(), String> {
        let _g = self.gate.lock().expect("oauth file test store");
        let mut map = self.read_map();
        map.insert(account.to_owned(), value.to_owned());
        self.write_map(&map)
    }
    fn delete(&self, account: &str) -> Result<(), String> {
        let _g = self.gate.lock().expect("oauth file test store");
        let mut map = self.read_map();
        map.remove(account);
        self.write_map(&map)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DiscoveryMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    revocation_endpoint: Option<String>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredHostRecord {
    ext_agent_host_id: String,
    #[serde(default)]
    issued_client_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredOAuthSession {
    issuer: String,
    token_endpoint: String,
    #[serde(default)]
    revocation_endpoint: Option<String>,
    client_id: String,
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    expires_at: u64,
    #[serde(default)]
    earliest_refresh_at: Option<u64>,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    account_label: Option<String>,
}

impl Drop for StoredOAuthSession {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Secret-free projection exposed to Settings UI and HTTP status routes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OpenAiOAuthStatus {
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_revoked: Option<bool>,
}

#[derive(Default)]
struct RuntimeState {
    pending_phase: Option<String>,
    last_error: Option<String>,
    remote_revoked: Option<bool>,
    cancel_tx: Option<watch::Sender<bool>>,
    #[cfg(debug_assertions)]
    pending_authorize_url: Option<String>,
}

pub type BrowserOpener = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub struct OpenAiOAuthManager {
    store: Arc<dyn OAuthSecretStore>,
    discovery_url: String,
    allow_loopback: bool,
    browser_opener: Option<BrowserOpener>,
    no_browser: bool,
    state: Mutex<RuntimeState>,
    refresh_lock: tokio::sync::Mutex<()>,
    callback_timeout: Duration,
}

fn new_uuid_v4() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "Secure randomness is unavailable".to_string())?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

impl OpenAiOAuthManager {
    pub fn production() -> Arc<Self> {
        #[cfg(debug_assertions)]
        if crate::secrets::test_overrides_permitted() {
            let discovery = std::env::var("PAPYRUS_TEST_OPENAI_OAUTH_DISCOVERY_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| DISCOVERY_URL.to_owned());
            let allow_loopback = discovery.starts_with("http://127.0.0.1:")
                || discovery.starts_with("http://localhost:");
            let no_browser = std::env::var("PAPYRUS_TEST_OPENAI_OAUTH_NO_BROWSER")
                .ok()
                .as_deref()
                == Some("1");
            let store: Arc<dyn OAuthSecretStore> =
                match std::env::var("PAPYRUS_TEST_OPENAI_OAUTH_FILE").ok() {
                    Some(path) if !path.trim().is_empty() => Arc::new(FileTestSecretStore {
                        path: std::path::PathBuf::from(path),
                        gate: Mutex::new(()),
                    }),
                    _ => Arc::new(OsSecretStore),
                };
            return Arc::new(Self {
                store,
                discovery_url: discovery,
                allow_loopback,
                browser_opener: None,
                no_browser,
                state: Mutex::new(RuntimeState::default()),
                refresh_lock: tokio::sync::Mutex::new(()),
                callback_timeout: CALLBACK_TIMEOUT,
            });
        }

        Arc::new(Self {
            store: Arc::new(OsSecretStore),
            discovery_url: DISCOVERY_URL.to_owned(),
            allow_loopback: false,
            browser_opener: None,
            no_browser: false,
            state: Mutex::new(RuntimeState::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
            callback_timeout: CALLBACK_TIMEOUT,
        })
    }

    pub fn with_store_and_discovery(
        store: Arc<dyn OAuthSecretStore>,
        discovery_url: String,
        allow_loopback: bool,
        browser_opener: Option<BrowserOpener>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            discovery_url,
            allow_loopback,
            browser_opener,
            no_browser: false,
            state: Mutex::new(RuntimeState::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
            callback_timeout: CALLBACK_TIMEOUT,
        })
    }

    #[cfg(debug_assertions)]
    pub fn debug_pending_authorize_url(&self) -> Option<String> {
        if !crate::secrets::test_overrides_permitted() {
            return None;
        }
        self.state
            .lock()
            .expect("openai oauth state")
            .pending_authorize_url
            .clone()
    }

    fn load_session(&self) -> Option<StoredOAuthSession> {
        let raw = self.store.get(SESSION_ACCOUNT)?;
        serde_json::from_str(&raw).ok()
    }

    fn save_session(&self, session: &StoredOAuthSession) -> Result<(), String> {
        let json = Zeroizing::new(serde_json::to_string(session).map_err(|e| e.to_string())?);
        self.store.set(SESSION_ACCOUNT, &json)
    }

    fn load_or_create_host(&self) -> Result<StoredHostRecord, String> {
        if let Some(raw) = self.store.get(HOST_ACCOUNT) {
            if let Ok(record) = serde_json::from_str::<StoredHostRecord>(&raw) {
                if !record.ext_agent_host_id.trim().is_empty() {
                    return Ok(record);
                }
            }
        }
        let record = StoredHostRecord {
            ext_agent_host_id: format!("urn:uuid:{}", new_uuid_v4()?),
            issued_client_id: None,
        };
        let json = serde_json::to_string(&record).map_err(|e| e.to_string())?;
        self.store.set(HOST_ACCOUNT, &json)?;
        Ok(record)
    }

    fn save_issued_client_id(&self, client_id: &str) -> Result<(), String> {
        let mut record = self.load_or_create_host()?;
        record.issued_client_id = Some(client_id.to_owned());
        let json = serde_json::to_string(&record).map_err(|e| e.to_string())?;
        self.store.set(HOST_ACCOUNT, &json)
    }

    pub fn is_connected(&self) -> bool {
        self.load_session().is_some_and(|session| {
            !session.access_token.is_empty() || !session.refresh_token.is_empty()
        })
    }

    pub fn status(&self) -> OpenAiOAuthStatus {
        let session = self.load_session();
        let guard = self.state.lock().expect("openai oauth state");
        if let Some(phase) = guard.pending_phase.clone() {
            return OpenAiOAuthStatus {
                state: "pending",
                pending_phase: Some(phase),
                account_label: session.as_ref().and_then(|s| s.account_label.clone()),
                expires_at: session.as_ref().map(|s| s.expires_at),
                last_error: None,
                remote_revoked: None,
            };
        }
        if let Some(session) = session {
            return OpenAiOAuthStatus {
                state: if guard.last_error.is_some() {
                    "error"
                } else {
                    "connected"
                },
                pending_phase: None,
                account_label: session.account_label.clone(),
                expires_at: Some(session.expires_at),
                last_error: guard.last_error.clone(),
                remote_revoked: None,
            };
        }
        OpenAiOAuthStatus {
            state: if guard.last_error.is_some() {
                "error"
            } else {
                "disconnected"
            },
            pending_phase: None,
            account_label: None,
            expires_at: None,
            last_error: guard.last_error.clone(),
            remote_revoked: guard.remote_revoked,
        }
    }

    fn set_phase(&self, phase: Option<String>) {
        self.state.lock().expect("openai oauth state").pending_phase = phase;
    }

    fn set_error(&self, error: Option<String>) {
        let mut guard = self.state.lock().expect("openai oauth state");
        guard.last_error = error;
        guard.pending_phase = None;
        guard.cancel_tx = None;
        #[cfg(debug_assertions)]
        {
            guard.pending_authorize_url = None;
        }
    }

    fn clear_pending(&self) {
        let mut guard = self.state.lock().expect("openai oauth state");
        guard.pending_phase = None;
        guard.cancel_tx = None;
        #[cfg(debug_assertions)]
        {
            guard.pending_authorize_url = None;
        }
    }

    /// Builds the OpenAI authorization URL, reusing an issued `oaiapp_*` client ID
    /// (and omitting `agent_name_hint`) on subsequent flows.
    pub fn build_authorize_url(
        authorization_endpoint: &str,
        issued_client_id: Option<&str>,
        ext_agent_host_id: &str,
        redirect_uri: &str,
        code_challenge: &str,
        state: &str,
        nonce: &str,
    ) -> Result<String, String> {
        let mut url = Url::parse(authorization_endpoint)
            .map_err(|_| "Invalid OpenAI authorization endpoint.".to_string())?;
        let client_id = issued_client_id
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(DYNAMIC_CLIENT_ID);
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("client_id", client_id);
            pairs.append_pair("ext_agent_host_id", ext_agent_host_id);
            if issued_client_id.is_none_or(|v| v.trim().is_empty()) {
                pairs.append_pair("agent_name_hint", AGENT_NAME_HINT);
            }
            pairs.append_pair("response_type", "code");
            pairs.append_pair("redirect_uri", redirect_uri);
            pairs.append_pair("scope", SCOPE);
            pairs.append_pair("resource", RESOURCE_URL);
            pairs.append_pair("code_challenge", code_challenge);
            pairs.append_pair("code_challenge_method", "S256");
            pairs.append_pair("state", state);
            pairs.append_pair("nonce", nonce);
        }
        Ok(url.to_string())
    }

    async fn discover(&self) -> Result<DiscoveryMetadata, String> {
        let client =
            crate::oauth_core::pinned_http_client(&self.discovery_url, self.allow_loopback).await?;
        let response = client
            .get(&self.discovery_url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|_| {
                "Cannot reach OpenAI sign-in discovery. Check your internet connection.".to_string()
            })?;
        if !response.status().is_success() {
            return Err(format!(
                "OpenAI sign-in discovery failed (HTTP {}).",
                response.status().as_u16()
            ));
        }
        let metadata: DiscoveryMetadata = response
            .json()
            .await
            .map_err(|_| "OpenAI sign-in discovery returned invalid metadata.".to_string())?;
        if !metadata.code_challenge_methods_supported.is_empty()
            && !metadata
                .code_challenge_methods_supported
                .iter()
                .any(|m| m == "S256")
        {
            return Err("OpenAI sign-in does not advertise PKCE S256 support.".into());
        }
        // Validate every endpoint URL eagerly against scheme/network rules.
        let _ = crate::oauth_core::pinned_http_client(
            &metadata.authorization_endpoint,
            self.allow_loopback,
        )
        .await?;
        let _ =
            crate::oauth_core::pinned_http_client(&metadata.token_endpoint, self.allow_loopback)
                .await?;
        if let Some(ref rev) = metadata.revocation_endpoint {
            let _ = crate::oauth_core::pinned_http_client(rev, self.allow_loopback).await?;
        }
        Ok(metadata)
    }

    /// Validates callback query parameters and returns `(code, client_id_override)`.
    pub fn validate_callback(
        query: &BTreeMap<String, String>,
        expected_state: &str,
        expected_issuer: &str,
        iss_required: bool,
    ) -> Result<(Zeroizing<String>, Option<String>), String> {
        if let Some(err) = query.get("error").filter(|v| !v.is_empty()) {
            let desc = query
                .get("error_description")
                .filter(|v| !v.is_empty())
                .map(String::as_str)
                .unwrap_or("Authorization was declined or failed.");
            return Err(format!("OpenAI sign-in did not complete ({err}): {desc}"));
        }
        let received_state = query.get("state").map(String::as_str).unwrap_or("");
        if !crate::oauth_core::constant_time_eq(received_state, expected_state) {
            return Err("OpenAI sign-in failed state verification. Please try again.".into());
        }
        if iss_required || query.contains_key("iss") {
            let iss = query.get("iss").map(String::as_str).unwrap_or("");
            if iss != expected_issuer {
                return Err("OpenAI sign-in returned an unexpected issuer.".into());
            }
        }
        let code = query
            .get("code")
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| "OpenAI sign-in returned no authorization code.".to_string())?;
        let client_id = query
            .get("client_id")
            .filter(|v| !v.trim().is_empty())
            .cloned();
        Ok((Zeroizing::new(code.clone()), client_id))
    }

    async fn exchange_token(
        &self,
        token_endpoint: &str,
        form: &[(&str, &str)],
    ) -> Result<serde_json::Value, String> {
        let client =
            crate::oauth_core::pinned_http_client(token_endpoint, self.allow_loopback).await?;
        let response = client
            .post(token_endpoint)
            .header("Accept", "application/json")
            .form(form)
            .send()
            .await
            .map_err(|_| "Cannot reach OpenAI to complete sign-in.".to_string())?;
        let status = response.status();
        let body: serde_json::Value = response.json().await.map_err(|_| {
            format!(
                "OpenAI token endpoint returned invalid JSON (HTTP {}).",
                status.as_u16()
            )
        })?;
        if !status.is_success() {
            let detail = extract_oauth_error(&body);
            return Err(format!(
                "OpenAI sign-in could not obtain access tokens (HTTP {}): {detail}",
                status.as_u16()
            ));
        }
        Ok(body)
    }

    pub async fn start_sign_in(
        self: &Arc<Self>,
        on_connected: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<OpenAiOAuthStatus, String> {
        self.cancel_sign_in();
        {
            let mut guard = self.state.lock().expect("openai oauth state");
            guard.last_error = None;
            guard.remote_revoked = None;
            guard.pending_phase = Some("Discovering OpenAI sign-in".into());
        }
        let metadata = match self.discover().await {
            Ok(m) => m,
            Err(err) => {
                self.set_error(Some(err.clone()));
                return Err(err);
            }
        };
        let host = match self.load_or_create_host() {
            Ok(h) => h,
            Err(err) => {
                self.set_error(Some(err.clone()));
                return Err(err);
            }
        };
        let (server, redirect_uri) =
            match crate::oauth_core::LoopbackServer::bind(CALLBACK_PATH).await {
                Ok(pair) => pair,
                Err(err) => {
                    self.set_error(Some(err.clone()));
                    return Err(err);
                }
            };
        let state = crate::oauth_core::random_urlsafe(32)?;
        let nonce = crate::oauth_core::random_urlsafe(32)?;
        let code_verifier = crate::oauth_core::random_urlsafe(32)?;
        let code_challenge = crate::oauth_core::pkce_s256(&code_verifier);
        let auth_url = match Self::build_authorize_url(
            &metadata.authorization_endpoint,
            host.issued_client_id.as_deref(),
            &host.ext_agent_host_id,
            &redirect_uri,
            &code_challenge,
            &state,
            &nonce,
        ) {
            Ok(u) => u,
            Err(err) => {
                self.set_error(Some(err.clone()));
                return Err(err);
            }
        };

        let (cancel_tx, cancel_rx) = watch::channel(false);
        {
            let mut guard = self.state.lock().expect("openai oauth state");
            guard.cancel_tx = Some(cancel_tx);
            guard.pending_phase = Some("Waiting for browser sign-in".into());
            #[cfg(debug_assertions)]
            {
                guard.pending_authorize_url = Some(auth_url.clone());
            }
        }

        if let Some(opener) = &self.browser_opener {
            if let Err(err) = opener(&auth_url) {
                self.set_error(Some(err.clone()));
                return Err(err);
            }
        } else if !self.no_browser {
            if let Err(err) = crate::oauth_core::open_system_browser(&auth_url).await {
                self.set_error(Some(err.clone()));
                return Err(err);
            }
        }

        let manager = Arc::clone(self);
        let fallback_client_id = host
            .issued_client_id
            .clone()
            .unwrap_or_else(|| DYNAMIC_CLIENT_ID.to_owned());
        let timeout = self.callback_timeout;
        tokio::spawn(async move {
            let outcome = manager
                .finish_sign_in(
                    server,
                    cancel_rx,
                    timeout,
                    metadata,
                    redirect_uri,
                    state,
                    code_verifier,
                    fallback_client_id,
                )
                .await;
            match outcome {
                Ok(()) => {
                    manager.clear_pending();
                    on_connected();
                }
                Err(err) => {
                    if err == "Sign-in was cancelled." {
                        manager.clear_pending();
                    } else {
                        manager.set_error(Some(err));
                    }
                }
            }
        });
        Ok(self.status())
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_sign_in(
        &self,
        server: crate::oauth_core::LoopbackServer,
        cancel_rx: watch::Receiver<bool>,
        timeout: Duration,
        metadata: DiscoveryMetadata,
        redirect_uri: String,
        expected_state: Zeroizing<String>,
        code_verifier: Zeroizing<String>,
        fallback_client_id: String,
    ) -> Result<(), String> {
        let callback = server.wait_for_callback(cancel_rx, timeout).await?;
        self.set_phase(Some("Completing sign-in".into()));
        let (code, cb_client_id) = Self::validate_callback(
            &callback.query,
            &expected_state,
            &metadata.issuer,
            metadata.authorization_response_iss_parameter_supported,
        )?;
        let client_id = cb_client_id.unwrap_or(fallback_client_id);
        let token_body = self
            .exchange_token(
                &metadata.token_endpoint,
                &[
                    ("grant_type", "authorization_code"),
                    ("client_id", &client_id),
                    ("code", &code),
                    ("redirect_uri", &redirect_uri),
                    ("code_verifier", &code_verifier),
                    ("resource", RESOURCE_URL),
                ],
            )
            .await?;
        let access_token = token_body
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "OpenAI sign-in returned no access token.".to_string())?
            .to_owned();
        let refresh_token = token_body
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let expires_in = token_body
            .get("expires_in")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(3600);
        let earliest_refresh_at = token_body
            .get("earliest_refresh_at")
            .and_then(serde_json::Value::as_u64);
        let scope = token_body
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(SCOPE)
            .to_owned();
        let account_label = token_body
            .get("id_token")
            .and_then(serde_json::Value::as_str)
            .and_then(extract_account_label);
        if client_id != DYNAMIC_CLIENT_ID {
            self.save_issued_client_id(&client_id)?;
        }
        let session = StoredOAuthSession {
            issuer: metadata.issuer,
            token_endpoint: metadata.token_endpoint,
            revocation_endpoint: metadata.revocation_endpoint,
            client_id,
            access_token,
            refresh_token,
            expires_at: now_secs().saturating_add(expires_in),
            earliest_refresh_at,
            scope,
            account_label,
        };
        self.save_session(&session)?;
        self.state.lock().expect("openai oauth state").last_error = None;
        Ok(())
    }

    pub fn cancel_sign_in(&self) -> OpenAiOAuthStatus {
        let mut guard = self.state.lock().expect("openai oauth state");
        if let Some(tx) = guard.cancel_tx.take() {
            let _ = tx.send(true);
        }
        guard.pending_phase = None;
        #[cfg(debug_assertions)]
        {
            guard.pending_authorize_url = None;
        }
        drop(guard);
        self.status()
    }

    /// Resolves a valid access token, performing single-flight refresh rotation
    /// when near expiry and respecting `earliest_refresh_at`.
    pub async fn access_token(&self) -> Result<Zeroizing<String>, String> {
        let now = now_secs();
        if let Some(session) = self.load_session() {
            if !session.access_token.is_empty()
                && (now.saturating_add(REFRESH_MARGIN_SECS) < session.expires_at
                    || (now < session.expires_at
                        && session
                            .earliest_refresh_at
                            .is_some_and(|earliest| now < earliest)))
            {
                return Ok(Zeroizing::new(session.access_token.clone()));
            }
        } else {
            return Err(
                "ChatGPT sign-in is required. Open Settings → Accounts and API keys.".into(),
            );
        }

        let _single_flight = self.refresh_lock.lock().await;
        let now = now_secs();
        let session = self.load_session().ok_or_else(|| {
            "ChatGPT sign-in is required. Open Settings → Accounts and API keys.".to_string()
        })?;
        // Re-check after acquiring the single-flight lock so concurrent callers
        // reuse the token rotated by the winner without issuing a duplicate POST.
        if !session.access_token.is_empty()
            && (now.saturating_add(REFRESH_MARGIN_SECS) < session.expires_at
                || (now < session.expires_at
                    && session
                        .earliest_refresh_at
                        .is_some_and(|earliest| now < earliest)))
        {
            return Ok(Zeroizing::new(session.access_token.clone()));
        }
        if session.refresh_token.is_empty() {
            let msg =
                "Your ChatGPT session expired. Sign in again in Settings → Accounts and API keys."
                    .to_string();
            self.set_error(Some(msg.clone()));
            return Err(msg);
        }
        let body = match self
            .exchange_token(
                &session.token_endpoint,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &session.refresh_token),
                    ("client_id", &session.client_id),
                    ("resource", RESOURCE_URL),
                ],
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                let friendly = format!(
                    "Your ChatGPT session could not be refreshed. Sign in again in Settings → Accounts and API keys. ({err})"
                );
                self.set_error(Some(friendly.clone()));
                return Err(friendly);
            }
        };
        let new_access = body
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "OpenAI token refresh returned no access token.".to_string())?
            .to_owned();
        let new_refresh = body
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| session.refresh_token.clone());
        let expires_in = body
            .get("expires_in")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(3600);
        let earliest_refresh_at = body
            .get("earliest_refresh_at")
            .and_then(serde_json::Value::as_u64);
        let scope = body
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| session.scope.clone());
        let account_label = body
            .get("id_token")
            .and_then(serde_json::Value::as_str)
            .and_then(extract_account_label)
            .or_else(|| session.account_label.clone());
        let updated = StoredOAuthSession {
            issuer: session.issuer.clone(),
            token_endpoint: session.token_endpoint.clone(),
            revocation_endpoint: session.revocation_endpoint.clone(),
            client_id: session.client_id.clone(),
            access_token: new_access.clone(),
            refresh_token: new_refresh,
            expires_at: now_secs().saturating_add(expires_in),
            earliest_refresh_at,
            scope,
            account_label,
        };
        self.save_session(&updated)?;
        self.state.lock().expect("openai oauth state").last_error = None;
        Ok(Zeroizing::new(new_access))
    }

    /// Best-effort remote revocation followed by unconditional local session wipe.
    /// Keeps `HOST_ACCOUNT` (`ext_agent_host_id` + `issued_client_id`) for reuse.
    /// Returns `Ok(remote_revoked)` without ever claiming revocation succeeded if it failed.
    pub async fn disconnect(&self) -> Result<bool, String> {
        self.cancel_sign_in();
        let session = self.load_session();
        let mut remote_revoked = false;
        if let Some(ref s) = session {
            if let Some(ref rev_url) = s.revocation_endpoint {
                let token = if !s.refresh_token.is_empty() {
                    s.refresh_token.as_str()
                } else {
                    s.access_token.as_str()
                };
                if !token.is_empty() {
                    if let Ok(client) =
                        crate::oauth_core::pinned_http_client(rev_url, self.allow_loopback).await
                    {
                        if let Ok(resp) = client
                            .post(rev_url)
                            .form(&[("token", token), ("client_id", s.client_id.as_str())])
                            .send()
                            .await
                        {
                            remote_revoked = resp.status().is_success();
                        }
                    }
                }
            }
        }
        let delete_res = self.store.delete(SESSION_ACCOUNT);
        {
            let mut guard = self.state.lock().expect("openai oauth state");
            guard.last_error = None;
            guard.pending_phase = None;
            guard.remote_revoked = Some(remote_revoked);
        }
        delete_res?;
        Ok(remote_revoked)
    }
}

fn extract_oauth_error(body: &serde_json::Value) -> String {
    if let Some(desc) = body
        .get("error_description")
        .and_then(serde_json::Value::as_str)
    {
        return desc.to_owned();
    }
    if let Some(detail) = body.get("detail").and_then(serde_json::Value::as_str) {
        return detail.to_owned();
    }
    if let Some(msg) = body
        .pointer("/error/message")
        .and_then(serde_json::Value::as_str)
    {
        return msg.to_owned();
    }
    if let Some(err) = body.get("error").and_then(serde_json::Value::as_str) {
        return err.to_owned();
    }
    "Unexpected response".to_owned()
}

fn extract_account_label(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    for key in ["email", "name"] {
        if let Some(value) = claims
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(value.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Form, http::StatusCode, routing::post, Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// CONFORMANCE: REQ-PAP-474 / UT-PAP-1282
    /// COUNTEREXAMPLE: subsequent sign-ins discard the issued `oaiapp_*` client_id,
    /// mismatched `iss`/`state` is accepted, concurrent refreshes race two POSTs with
    /// the same rotating refresh token, or failed remote revocation reports success
    /// or leaves local tokens stored.
    #[test]
    fn ut_pap_1282_authorize_url_and_callback_validation() {
        let first = OpenAiOAuthManager::build_authorize_url(
            "https://auth.openai.com/api/accounts/authorize",
            None,
            "urn:uuid:host-1",
            "http://127.0.0.1:1234/callback",
            "chal",
            "state1",
            "nonce1",
        )
        .unwrap();
        let u1 = Url::parse(&first).unwrap();
        let q1: BTreeMap<_, _> = u1.query_pairs().into_owned().collect();
        assert_eq!(
            q1.get("client_id").map(String::as_str),
            Some(DYNAMIC_CLIENT_ID)
        );
        assert_eq!(
            q1.get("agent_name_hint").map(String::as_str),
            Some(AGENT_NAME_HINT)
        );
        assert_eq!(
            q1.get("ext_agent_host_id").map(String::as_str),
            Some("urn:uuid:host-1")
        );
        assert_eq!(
            q1.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(q1.get("resource").map(String::as_str), Some(RESOURCE_URL));
        assert_eq!(q1.get("scope").map(String::as_str), Some(SCOPE));

        let second = OpenAiOAuthManager::build_authorize_url(
            "https://auth.openai.com/api/accounts/authorize",
            Some("oaiapp_issued123"),
            "urn:uuid:host-1",
            "http://127.0.0.1:1234/callback",
            "chal2",
            "state2",
            "nonce2",
        )
        .unwrap();
        let u2 = Url::parse(&second).unwrap();
        let q2: BTreeMap<_, _> = u2.query_pairs().into_owned().collect();
        assert_eq!(
            q2.get("client_id").map(String::as_str),
            Some("oaiapp_issued123")
        );
        assert!(!q2.contains_key("agent_name_hint"));

        let mut bad_state = BTreeMap::new();
        bad_state.insert("code".into(), "c1".into());
        bad_state.insert("state".into(), "wrong".into());
        bad_state.insert("iss".into(), "https://auth.openai.com".into());
        assert!(OpenAiOAuthManager::validate_callback(
            &bad_state,
            "expected",
            "https://auth.openai.com",
            true
        )
        .is_err());

        let mut bad_iss = bad_state.clone();
        bad_iss.insert("state".into(), "expected".into());
        bad_iss.insert("iss".into(), "https://evil.example".into());
        assert!(OpenAiOAuthManager::validate_callback(
            &bad_iss,
            "expected",
            "https://auth.openai.com",
            true
        )
        .is_err());

        let mut ok_cb = BTreeMap::new();
        ok_cb.insert("code".into(), "ac.1.secret".into());
        ok_cb.insert("state".into(), "expected".into());
        ok_cb.insert("iss".into(), "https://auth.openai.com".into());
        ok_cb.insert("client_id".into(), "oaiapp_new99".into());
        let (code, cid) = OpenAiOAuthManager::validate_callback(
            &ok_cb,
            "expected",
            "https://auth.openai.com",
            true,
        )
        .unwrap();
        assert_eq!(code.as_str(), "ac.1.secret");
        assert_eq!(cid.as_deref(), Some("oaiapp_new99"));
    }

    #[tokio::test]
    async fn ut_pap_1282_single_flight_refresh_and_honest_disconnect() {
        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let hits = refresh_hits.clone();
        let app = Router::new()
            .route(
                "/token",
                post(move |Form(form): Form<BTreeMap<String, String>>| {
                    let hits = hits.clone();
                    async move {
                        assert_eq!(
                            form.get("grant_type").map(String::as_str),
                            Some("refresh_token")
                        );
                        let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Json(json!({
                            "access_token": format!("fresh-access-{n}"),
                            "refresh_token": format!("fresh-refresh-{n}"),
                            "expires_in": 3600,
                            "earliest_refresh_at": now_secs() + 1800,
                            "scope": SCOPE
                        }))
                    }
                }),
            )
            .route(
                "/revoke",
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let store = Arc::new(MemorySecretStore::new());
        let manager = OpenAiOAuthManager::with_store_and_discovery(
            store.clone(),
            format!("http://{addr}/discovery"),
            true,
            None,
        );
        manager
            .save_session(&StoredOAuthSession {
                issuer: format!("http://{addr}"),
                token_endpoint: format!("http://{addr}/token"),
                revocation_endpoint: Some(format!("http://{addr}/revoke")),
                client_id: "oaiapp_test".into(),
                access_token: "stale-access".into(),
                refresh_token: "rt-initial".into(),
                expires_at: now_secs().saturating_sub(10),
                earliest_refresh_at: None,
                scope: SCOPE.into(),
                account_label: Some("author@example.com".into()),
            })
            .unwrap();
        manager.save_issued_client_id("oaiapp_test").unwrap();

        let (t1, t2) = tokio::join!(manager.access_token(), manager.access_token());
        assert_eq!(t1.unwrap().as_str(), "fresh-access-1");
        assert_eq!(t2.unwrap().as_str(), "fresh-access-1");
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);

        let saved = manager.load_session().unwrap();
        assert_eq!(saved.refresh_token, "fresh-refresh-1");

        let revoked = manager.disconnect().await.unwrap();
        assert!(!revoked, "failed remote revocation must report false");
        assert!(
            !manager.is_connected(),
            "local session must be wiped unconditionally"
        );
        assert!(
            store.get(HOST_ACCOUNT).is_some(),
            "host record persists across disconnect"
        );
        assert_eq!(manager.status().remote_revoked, Some(false));
    }

    #[tokio::test]
    async fn ut_pap_1282_loopback_listener_ignores_unrelated_requests() {
        let (server, redirect_uri) = crate::oauth_core::LoopbackServer::bind("/callback")
            .await
            .unwrap();
        let (_tx, rx) = watch::channel(false);
        let waiter =
            tokio::spawn(async move { server.wait_for_callback(rx, Duration::from_secs(5)).await });
        let client = crate::http_client::client();
        let base = redirect_uri.strip_suffix("/callback").unwrap();
        let bad = client
            .get(format!("{base}/favicon.ico"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let good = client
            .get(format!("{redirect_uri}?code=ok&state=s1"))
            .send()
            .await
            .unwrap();
        assert_eq!(good.status(), StatusCode::OK);
        let cb = waiter.await.unwrap().unwrap();
        assert_eq!(cb.query.get("code").map(String::as_str), Some("ok"));
        assert_eq!(cb.query.get("state").map(String::as_str), Some("s1"));
    }

    /// CONFORMANCE: REQ-PAP-474 / UT-PAP-1284
    /// COUNTEREXAMPLE: invalid auth mode is accepted, OAuth accounts leak into
    /// PROVIDER_KEYS, or status projections serialize tokens or client_id.
    #[test]
    fn ut_pap_1284_auth_mode_validation_isolation_and_secret_free_status() {
        assert_eq!(OpenAiAuthMode::parse(None).unwrap(), None);
        assert_eq!(
            OpenAiAuthMode::parse(Some("api_key")).unwrap(),
            Some(OpenAiAuthMode::ApiKey)
        );
        assert_eq!(
            OpenAiAuthMode::parse(Some("chatgpt_oauth")).unwrap(),
            Some(OpenAiAuthMode::ChatGptOAuth)
        );
        assert!(OpenAiAuthMode::parse(Some("invalid_mode")).is_err());

        // Explicit choice never silently switches even when only the other credential exists.
        assert_eq!(
            OpenAiAuthMode::resolve(Some(OpenAiAuthMode::ChatGptOAuth), true, false),
            OpenAiAuthMode::ChatGptOAuth
        );
        assert_eq!(
            OpenAiAuthMode::resolve(None, false, true),
            OpenAiAuthMode::ChatGptOAuth
        );
        assert_eq!(
            OpenAiAuthMode::resolve(None, true, true),
            OpenAiAuthMode::ApiKey
        );

        for forbidden in [SESSION_ACCOUNT, HOST_ACCOUNT] {
            assert!(
                !crate::secrets::PROVIDER_KEYS
                    .iter()
                    .any(|(_, account)| *account == forbidden),
                "{forbidden} must never appear in PROVIDER_KEYS"
            );
        }

        let store = Arc::new(MemorySecretStore::new());
        let manager = OpenAiOAuthManager::with_store_and_discovery(
            store,
            "http://127.0.0.1:9/discovery".into(),
            true,
            None,
        );
        manager
            .save_session(&StoredOAuthSession {
                issuer: "https://auth.openai.com".into(),
                token_endpoint: "https://auth.openai.com/token".into(),
                revocation_endpoint: None,
                client_id: "oaiapp_secret_cid".into(),
                access_token: "at_secret_value".into(),
                refresh_token: "rt_secret_value".into(),
                expires_at: now_secs() + 3600,
                earliest_refresh_at: None,
                scope: SCOPE.into(),
                account_label: Some("user@example.com".into()),
            })
            .unwrap();
        let status_json = serde_json::to_string(&manager.status()).unwrap();
        for secret in ["at_secret_value", "rt_secret_value", "oaiapp_secret_cid"] {
            assert!(!status_json.contains(secret), "status leaked {secret}");
        }
        assert!(status_json.contains("user@example.com"));
    }
}
