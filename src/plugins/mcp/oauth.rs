//! Scoped browser authorization and token rotation. REQ-PAP-339 / DET-PAP-334.
use crate::plugins::credentials::{CredentialIdentity, CredentialVault};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures::StreamExt;
use reqwest::{Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{watch, Mutex},
};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, String>;
const MAX_BODY: usize = 1024 * 1024;

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthConfig {
    pub client_id: Option<String>,
    pub client_metadata_url: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Metadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    revocation_endpoint: Option<String>,
    authorization_response_iss_parameter_supported: bool,
    #[serde(default)]
    client_id_metadata_document_supported: bool,
}

#[derive(Serialize, Deserialize)]
struct StoredToken {
    resource: String,
    metadata: Metadata,
    client_id: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_at: u64,
    scope: String,
}
impl Drop for StoredToken {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

pub struct OAuthClient {
    resource: String,
    identity: CredentialIdentity,
    vault: Arc<dyn CredentialVault>,
    config: OAuthConfig,
    gate: Mutex<()>,
    active: AtomicBool,
    cancelled: watch::Sender<bool>,
    publication: std::sync::Mutex<()>,
    rejected: AtomicBool,
    challenged_scopes: std::sync::Mutex<Vec<String>>,
    verified: AtomicBool,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn random() -> Result<Zeroizing<String>> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Secure randomness is unavailable".to_string())?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(bytes)))
}

pub(super) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && !ip.is_documentation()
                && ip.octets()[0] != 0
                && ip.octets()[0] < 224
                && !(ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
                && !(ip.octets()[0] == 198 && (18..=19).contains(&ip.octets()[1]))
                && !(ip.octets()[0] == 192 && ip.octets()[1] == 0 && ip.octets()[2] == 0)
                && !(ip.octets()[0] == 192 && ip.octets()[1] == 88 && ip.octets()[2] == 99)
        }
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(|v| public_ip(IpAddr::V4(v)))
            .unwrap_or(
                (0x2000..0x4000).contains(&ip.segments()[0])
                    && !(ip.segments()[0] == 0x2001
                        && (ip.segments()[1] < 0x0200 || ip.segments()[1] == 0x0db8))
                    && ip.segments()[0] != 0x2002
                    && !(ip.segments()[0] == 0x3fff && ip.segments()[1] < 0x1000)
                    && !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !ip.is_unique_local()
                    && !ip.is_unicast_link_local(),
            ),
    }
}

/// Resolve and pin every discovery/token destination. No redirect following or
/// second DNS lookup is permitted after validation.
async fn client_for(endpoint: &str, resource: &str) -> Result<reqwest::Client> {
    let url = Url::parse(endpoint).map_err(|_| "Invalid authorization endpoint".to_string())?;
    let original = Url::parse(resource).map_err(|_| "Invalid MCP resource".to_string())?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("Authorization URL contains forbidden information".into());
    }
    let host = url.host_str().ok_or("Authorization URL has no host")?;
    let port = url
        .port_or_known_default()
        .ok_or("Invalid authorization URL scheme")?;
    let loopback = original.scheme() == "http"
        && original.host() == url.host()
        && original.port_or_known_default() == Some(port);
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("Authorization endpoints must use HTTPS".into());
    }
    let addresses = tokio::net::lookup_host((host.trim_matches(['[', ']']), port))
        .await
        .map_err(|_| "Cannot resolve the authorization service".to_string())?
        .collect::<Vec<_>>();
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|a| !public_ip(a.ip()) && !(loopback && a.ip().is_loopback()))
    {
        return Err(
            "Authorization metadata cannot access a private or local network destination".into(),
        );
    }
    crate::http_client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "Cannot create the authorization connection".into())
}

async fn json_request(
    endpoint: &str,
    resource: &str,
    method: Method,
    form: Option<&[(String, String)]>,
    body: Option<Value>,
) -> Result<Value> {
    let client = client_for(endpoint, resource).await?;
    let mut request = client
        .request(method, endpoint)
        .header("Accept", "application/json");
    if let Some(form) = form {
        request = request.form(form);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request
        .send()
        .await
        .map_err(|_| "Authorization service is unreachable".to_string())?;
    if !response.status().is_success() {
        return Err(format!("Authorization service rejected the request (HTTP {}). Sign in again or check service configuration.",response.status().as_u16()));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "Authorization response was interrupted".to_string())?;
        if bytes.len().saturating_add(chunk.len()) > MAX_BODY {
            return Err("Authorization response exceeds its size limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid authorization response".into())
}

fn challenge_parameter(header: &str, name: &str) -> Option<String> {
    let pattern = format!(r#"(?i)(?:^|[,\s]){}="([^"]*)""#, regex::escape(name));
    regex::Regex::new(&pattern)
        .ok()?
        .captures(header)?
        .get(1)
        .map(|m| m.as_str().to_string())
}

impl OAuthClient {
    pub fn new(
        resource: &str,
        installation: &str,
        server: &str,
        vault: Arc<dyn CredentialVault>,
        config: OAuthConfig,
    ) -> Result<Self> {
        let resource = Url::parse(resource)
            .map_err(|_| "Invalid MCP resource".to_string())?
            .to_string();
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(resource.as_bytes()));
        let identity = CredentialIdentity::new(installation, server, format!("oauth-{digest}"))
            .map_err(|e| e.to_string())?;
        let (cancelled, _) = watch::channel(false);
        Ok(Self {
            resource,
            identity,
            vault,
            config,
            gate: Mutex::new(()),
            active: AtomicBool::new(true),
            cancelled,
            publication: std::sync::Mutex::new(()),
            rejected: AtomicBool::new(false),
            challenged_scopes: std::sync::Mutex::new(Vec::new()),
            verified: AtomicBool::new(false),
        })
    }

    pub fn cancel(&self) {
        let _publication = self.publication.lock().unwrap();
        self.active.store(false, Ordering::SeqCst);
        self.cancelled.send_replace(true);
    }
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }
    pub fn credential_id(&self) -> &str {
        self.identity.credential_id()
    }
    pub fn configured(&self) -> bool {
        self.vault.configured(&self.identity).unwrap_or(false)
    }

    pub fn challenge(&self, header: &str, invalid_token: bool) {
        if invalid_token {
            self.rejected.store(true, Ordering::SeqCst);
        }
        if let Some(scope) = challenge_parameter(header, "scope") {
            *self.challenged_scopes.lock().unwrap() =
                scope.split_whitespace().map(str::to_string).collect();
        }
    }
    pub fn can_refresh(&self) -> bool {
        self.load()
            .ok()
            .flatten()
            .is_some_and(|stored| stored.refresh_token.is_some())
    }
    pub fn matches_resource(&self, endpoint: &str) -> bool {
        Url::parse(endpoint).is_ok_and(|url| url.as_str() == self.resource)
    }

    fn load(&self) -> Result<Option<StoredToken>> {
        let bytes = self
            .vault
            .read_for_launch(&self.identity)
            .map_err(|_| "Cannot read authorization from protected storage".to_string())?;
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        let stored: StoredToken = serde_json::from_slice(&bytes).map_err(|_| {
            "Stored authorization is invalid; disconnect and sign in again".to_string()
        })?;
        if self
            .config
            .client_metadata_url
            .as_ref()
            .is_some_and(|url| url != &stored.client_id)
        {
            return Err("The OAuth client registration changed; sign in again".into());
        }
        if stored.resource != self.resource {
            return Err("Stored authorization belongs to a different MCP resource".into());
        }
        if self
            .config
            .client_id
            .as_ref()
            .is_some_and(|id| id != &stored.client_id)
        {
            return Err("Stored authorization belongs to a different OAuth client. Disconnect and sign in again.".into());
        }
        Ok(Some(stored))
    }

    fn save(&self, stored: &StoredToken) -> Result<()> {
        let _publication = self.publication.lock().unwrap();
        if !self.is_active() {
            return Err("Authorization was cancelled".into());
        }
        let bytes = Zeroizing::new(
            serde_json::to_vec(stored).map_err(|_| "Cannot encode authorization".to_string())?,
        );
        self.vault
            .set(&self.identity, &bytes)
            .map_err(|_| "Cannot save authorization in protected storage".into())
    }

    pub async fn token(&self) -> Result<Option<Zeroizing<String>>> {
        let _gate = self.gate.lock().await;
        if !self.is_active() {
            return Err("Authorization was cancelled".into());
        }
        let Some(mut stored) = self.load()? else {
            return Ok(None);
        };
        if !self.verified.load(Ordering::SeqCst) {
            let (metadata, _) = self.discover().await?;
            if metadata.issuer != stored.metadata.issuer {
                return Err(
                    "The service authorization issuer changed. Disconnect and sign in again."
                        .into(),
                );
            }
            stored.metadata = metadata;
            self.verified.store(true, Ordering::SeqCst);
        }
        if self.rejected.load(Ordering::SeqCst) || stored.expires_at <= now().saturating_add(30) {
            let refresh = stored
                .refresh_token
                .as_ref()
                .ok_or("Sign in again: authorization expired")?;
            let fields = vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), refresh.clone()),
                ("client_id".into(), stored.client_id.clone()),
                ("resource".into(), self.resource.clone()),
            ];
            let response = json_request(
                &stored.metadata.token_endpoint,
                &self.resource,
                Method::POST,
                Some(&fields),
                None,
            )
            .await?;
            apply_token(&mut stored, &response)?;
            self.save(&stored)?;
            self.rejected.store(false, Ordering::SeqCst);
        }
        if !self.is_active() {
            return Err("Authorization was cancelled before dispatch".into());
        }
        Ok(Some(Zeroizing::new(stored.access_token.clone())))
    }

    async fn discover(&self) -> Result<(Metadata, Vec<String>)> {
        let client = client_for(&self.resource, &self.resource).await?;
        let response=client.post(&self.resource).header("Accept","application/json, text/event-stream").json(&json!({"jsonrpc":"2.0","id":"oauth-discovery","method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"Papyrus","version":env!("CARGO_PKG_VERSION")}}})).send().await.map_err(|_| "Cannot contact the MCP service".to_string())?;
        let header = response
            .headers()
            .get("www-authenticate")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let challenge_scopes = challenge_parameter(header, "scope");
        let original = Url::parse(&self.resource).map_err(|_| "Invalid resource".to_string())?;
        let metadata_url = challenge_parameter(header, "resource_metadata").unwrap_or_else(|| {
            let mut url = original.clone();
            url.set_query(None);
            url.set_path(&format!(
                "/.well-known/oauth-protected-resource{}",
                original.path().trim_end_matches('/')
            ));
            url.to_string()
        });
        let resource_meta =
            match json_request(&metadata_url, &self.resource, Method::GET, None, None).await {
                Ok(value) => value,
                Err(error)
                    if challenge_parameter(header, "resource_metadata").is_none()
                        && original.path() != "/" =>
                {
                    let mut root = original.clone();
                    root.set_query(None);
                    root.set_path("/.well-known/oauth-protected-resource");
                    json_request(root.as_str(), &self.resource, Method::GET, None, None)
                        .await
                        .map_err(|_| error)?
                }
                Err(error) => return Err(error),
            };
        let resource = resource_meta
            .get("resource")
            .and_then(Value::as_str)
            .ok_or("Protected-resource metadata has no resource identity")?;
        if Url::parse(resource).ok() != Some(original) {
            return Err(
                "Protected-resource identity does not match the selected MCP endpoint".into(),
            );
        }
        let issuer = resource_meta
            .get("authorization_servers")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .ok_or("No authorization server was advertised")?;
        let mut issuer_url =
            Url::parse(issuer).map_err(|_| "Invalid authorization issuer".to_string())?;
        if issuer_url.query().is_some() || issuer_url.fragment().is_some() {
            return Err("Invalid authorization issuer".into());
        }
        let issuer_path = issuer_url.path().trim_end_matches('/').to_string();
        issuer_url.set_path(&format!(
            "/.well-known/oauth-authorization-server{issuer_path}"
        ));
        let auth_meta = match json_request(
            issuer_url.as_str(),
            &self.resource,
            Method::GET,
            None,
            None,
        )
        .await
        {
            Ok(value) => value,
            Err(_) => {
                issuer_url.set_path(&format!("/.well-known/openid-configuration{issuer_path}"));
                match json_request(issuer_url.as_str(), &self.resource, Method::GET, None, None)
                    .await
                {
                    Ok(value) => value,
                    Err(_) if !issuer_path.is_empty() => {
                        issuer_url
                            .set_path(&format!("{issuer_path}/.well-known/openid-configuration"));
                        json_request(issuer_url.as_str(), &self.resource, Method::GET, None, None)
                            .await?
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        if auth_meta.get("issuer").and_then(Value::as_str) != Some(issuer) {
            return Err("Authorization-server issuer mismatch".into());
        }
        if !auth_meta
            .get("code_challenge_methods_supported")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|v| v == "S256"))
        {
            return Err("The authorization server does not support required PKCE S256".into());
        }
        let endpoint = |key: &str| -> Result<String> {
            auth_meta
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| format!("Authorization metadata is missing {key}"))
        };
        let metadata = Metadata {
            issuer: issuer.into(),
            authorization_endpoint: endpoint("authorization_endpoint")?,
            token_endpoint: endpoint("token_endpoint")?,
            registration_endpoint: auth_meta
                .get("registration_endpoint")
                .and_then(Value::as_str)
                .map(str::to_string),
            revocation_endpoint: auth_meta
                .get("revocation_endpoint")
                .and_then(Value::as_str)
                .map(str::to_string),
            authorization_response_iss_parameter_supported: auth_meta
                .get("authorization_response_iss_parameter_supported")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            client_id_metadata_document_supported: auth_meta
                .get("client_id_metadata_document_supported")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        client_for(&metadata.authorization_endpoint, &self.resource).await?;
        client_for(&metadata.token_endpoint, &self.resource).await?;
        let mut scopes: Vec<String> = challenge_scopes
            .map(|s| s.split_whitespace().map(str::to_string).collect())
            .unwrap_or_else(|| {
                resource_meta
                    .get("scopes_supported")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            });
        scopes.extend(self.challenged_scopes.lock().unwrap().iter().cloned());
        if let Some(stored) = self.load()? {
            scopes.extend(stored.scope.split_whitespace().map(str::to_string));
        }
        scopes.sort();
        scopes.dedup();
        Ok((metadata, scopes))
    }

    pub async fn authorize(&self) -> Result<()> {
        let _gate = self.gate.lock().await;
        let mut cancel = self.cancelled.subscribe();
        if *cancel.borrow() {
            return Err("Authorization was cancelled".into());
        }
        tokio::select! {
            result=tokio::time::timeout(Duration::from_secs(300),self.authorize_inner())=>result.map_err(|_| "Sign-in timed out. Try again.".to_string())?,
            _=cancel.changed()=>Err("Sign-in was cancelled".into()),
        }
    }

    async fn authorize_inner(&self) -> Result<()> {
        self.authorize_with_browser(|url| async move { open_browser(&url).await })
            .await
    }

    async fn authorize_with_browser<F, Fut>(&self, browser: F) -> Result<()>
    where
        F: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = Result<()>>,
    {
        let (metadata, scopes) = self.discover().await?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| "Cannot open the local authorization callback".to_string())?;
        let port = listener
            .local_addr()
            .map_err(|_| "Cannot read the callback port".to_string())?
            .port();
        let path = "/oauth/callback".to_string();
        let redirect = format!("http://127.0.0.1:{port}{path}");
        let client_id = if let Some(id) = &self.config.client_id {
            id.clone()
        } else if let Some(url) = &self.config.client_metadata_url {
            if !metadata.client_id_metadata_document_supported {
                return Err("This service does not support client metadata documents. Configure a registered client ID.".into());
            }
            client_for(url, &self.resource).await?;
            url.clone()
        } else {
            let endpoint=metadata.registration_endpoint.as_ref().ok_or("This service requires a pre-registered client ID or client metadata URL in the plugin OAuth configuration")?;
            let registration=json_request(endpoint,&self.resource,Method::POST,None,Some(json!({"client_name":"Papyrus", "redirect_uris":[redirect],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none","application_type":"native"}))).await?;
            if registration
                .get("token_endpoint_auth_method")
                .and_then(Value::as_str)
                .is_some_and(|v| v != "none")
            {
                return Err(
                    "The server requires unsupported confidential-client authentication".into(),
                );
            }
            registration
                .get("client_id")
                .and_then(Value::as_str)
                .ok_or("The server did not register a client identity")?
                .to_string()
        };
        let state = random()?;
        let verifier = random()?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut authorization = Url::parse(&metadata.authorization_endpoint)
            .map_err(|_| "Invalid browser authorization endpoint".to_string())?;
        authorization.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("resource", self.resource.as_str()),
            ("scope", scopes.join(" ").as_str()),
        ]);
        browser(authorization.to_string()).await?;
        let code = loop {
            let (mut stream, _) = listener
                .accept()
                .await
                .map_err(|_| "Authorization callback failed".to_string())?;
            let mut bytes = Zeroizing::new(Vec::new());
            let read = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let mut chunk = [0u8; 1024];
                    let n = stream
                        .read(&mut chunk)
                        .await
                        .map_err(|_| "Cannot read the callback".to_string())?;
                    if n == 0 {
                        return Err("Incomplete callback".to_string());
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                    if bytes.len() > 8192 {
                        return Err("Callback exceeded its size limit".to_string());
                    }
                    if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                        return Ok(());
                    }
                }
            })
            .await;
            if !matches!(read, Ok(Ok(()))) {
                continue;
            }
            let request = std::str::from_utf8(&bytes).unwrap_or("");
            let Some(callback) = parse_callback_request_target(request, port) else {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\nCache-Control: no-store\r\n\r\nInvalid callback request.",
                    )
                    .await;
                continue;
            };
            if callback.path() != path {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                continue;
            }
            if !callback_has_expected_state(&callback, state.as_str()) {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\nCache-Control: no-store\r\n\r\nAuthorization was rejected. Return to Papyrus.",
                    )
                    .await;
                continue;
            }
            let result = validate_callback(&callback, &path, state.as_str(), &metadata);
            let response = if result.is_ok() {
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\nCache-Control: no-store\r\n\r\nAuthorization received. Return to Papyrus to check the connection."
            } else {
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\nCache-Control: no-store\r\n\r\nAuthorization was rejected. Return to Papyrus."
            };
            let _ = stream.write_all(response.as_bytes()).await;
            break result?;
        };
        let fields = vec![
            ("grant_type".into(), "authorization_code".into()),
            ("code".into(), code.as_str().into()),
            ("code_verifier".into(), verifier.as_str().into()),
            ("redirect_uri".into(), redirect),
            ("client_id".into(), client_id.clone()),
            ("resource".into(), self.resource.clone()),
        ];
        if !self.is_active() {
            return Err("Sign-in was cancelled; authorization was not exchanged".into());
        }
        let response = json_request(
            &metadata.token_endpoint,
            &self.resource,
            Method::POST,
            Some(&fields),
            None,
        )
        .await?;
        let mut stored = StoredToken {
            resource: self.resource.clone(),
            metadata,
            client_id,
            access_token: String::new(),
            refresh_token: None,
            expires_at: 0,
            scope: scopes.join(" "),
        };
        apply_token(&mut stored, &response)?;
        self.save(&stored)?;
        self.rejected.store(false, Ordering::SeqCst);
        self.verified.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub async fn disconnect(&self) -> Result<String> {
        self.cancel();
        let _gate = self.gate.lock().await;
        let stored = self.load().ok().flatten();
        self.vault
            .delete(&self.identity)
            .map_err(|_| "Cannot delete authorization from protected storage".to_string())?;
        if let Some(stored) = stored {
            if let Some(endpoint) = &stored.metadata.revocation_endpoint {
                let fields: Vec<(String, String)> = vec![
                    (
                        "token".into(),
                        stored
                            .refresh_token
                            .as_ref()
                            .unwrap_or(&stored.access_token)
                            .clone(),
                    ),
                    ("client_id".into(), stored.client_id.clone()),
                ];
                let client = match client_for(endpoint, &self.resource).await {
                    Ok(client) => client,
                    Err(_) => return Ok(
                        "Local authorization deleted; remote revocation could not be confirmed."
                            .into(),
                    ),
                };
                if client
                    .post(endpoint)
                    .form(&fields)
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success())
                {
                    return Ok(
                        "Local authorization deleted; the service accepted the revocation request."
                            .into(),
                    );
                }
                return Ok(
                    "Local authorization deleted; remote revocation could not be confirmed.".into(),
                );
            }
        }
        Ok("Local authorization deleted. Remote revocation was not performed.".into())
    }
}

fn apply_token(stored: &mut StoredToken, response: &Value) -> Result<()> {
    let token = response
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() < 65536)
        .ok_or("The service returned no usable access token")?;
    if !response
        .get("token_type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("bearer"))
    {
        return Err("Unsupported OAuth token type".into());
    }
    let expires = response
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|v| *v > 0)
        .ok_or("The service returned no usable token lifetime")?;
    stored.access_token = token.into();
    if let Some(refresh) = response.get("refresh_token").and_then(Value::as_str) {
        stored.refresh_token = Some(refresh.into());
    }
    if let Some(scope) = response.get("scope").and_then(Value::as_str) {
        stored.scope = scope.into();
    }
    stored.expires_at = now().saturating_add(expires);
    Ok(())
}

fn parse_callback_request_target(request: &str, port: u16) -> Option<Url> {
    let first = request
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>();
    if first.len() != 3 || first[0] != "GET" || !first[1].starts_with('/') {
        return None;
    }
    let parsed = Url::parse(&format!("http://127.0.0.1:{port}{}", first[1])).ok()?;
    (parsed.host_str() == Some("127.0.0.1") && parsed.port() == Some(port)).then_some(parsed)
}

fn callback_has_expected_state(url: &Url, expected_state: &str) -> bool {
    let mut matched = false;
    for (key, value) in url.query_pairs() {
        if key == "state" {
            if matched || value != expected_state {
                return false;
            }
            matched = true;
        }
    }
    matched
}

fn validate_callback(
    url: &Url,
    path: &str,
    state: &str,
    metadata: &Metadata,
) -> Result<Zeroizing<String>> {
    if url.path() != path {
        return Err("Callback path mismatch".into());
    }
    let mut values = std::collections::BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if values
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err("Duplicate callback parameter".into());
        }
    }
    if values.get("state").map(String::as_str) != Some(state) {
        return Err("Sign-in state mismatch".into());
    }
    match values.get("iss") {
        Some(issuer) if issuer != &metadata.issuer => return Err("Sign-in issuer mismatch".into()),
        None if metadata.authorization_response_iss_parameter_supported => {
            return Err("Sign-in issuer is missing".into())
        }
        _ => {}
    }
    if values.contains_key("error") {
        return Err("Sign-in was denied or cancelled. No authorization was saved.".into());
    }
    values
        .get("code")
        .filter(|v| !v.is_empty())
        .map(|v| Zeroizing::new(v.clone()))
        .ok_or_else(|| "Sign-in returned no authorization code".into())
}

/// REQ-PAP-339 / issue #1160: how each platform hands the sign-in page to the
/// system browser. Windows has no `xdg-open`, and `cmd /c start` would split
/// the OAuth query at every `&`, so it opens through `ShellExecuteExW`;
/// `xdg-open` is for Linux only and anything else refuses explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrowserOpener {
    MacOpen,
    WindowsShellExecute,
    XdgOpen,
}

fn browser_opener(os: &str) -> Option<BrowserOpener> {
    match os {
        "macos" => Some(BrowserOpener::MacOpen),
        "windows" => Some(BrowserOpener::WindowsShellExecute),
        "linux" => Some(BrowserOpener::XdgOpen),
        _ => None,
    }
}

/// Only an absolute web address goes to the opener: the shell would happily
/// run a file path or another scheme, and the URL travels as one argument.
fn openable(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c == '\0' || c.is_control())
}

async fn open_browser(url: &str) -> Result<()> {
    const FAILED: &str = "Cannot open the system browser";
    if !openable(url) {
        return Err(FAILED.into());
    }
    let program = match browser_opener(std::env::consts::OS) {
        Some(BrowserOpener::MacOpen) => "/usr/bin/open",
        Some(BrowserOpener::XdgOpen) => "xdg-open",
        Some(BrowserOpener::WindowsShellExecute) => {
            let url = url.to_owned();
            return tokio::task::spawn_blocking(move || shell_execute(&url))
                .await
                .map_err(|_| FAILED.to_string())?;
        }
        None => return Err(FAILED.into()),
    };
    tokio::process::Command::new(program)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map_err(|_| FAILED.to_string())
        .and_then(|s| {
            if s.success() {
                Ok(())
            } else {
                Err(FAILED.into())
            }
        })
}

#[cfg(windows)]
fn shell_execute(url: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
    let file: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    // SAFETY: an all-zero SHELLEXECUTEINFOW is the documented empty request;
    // the two strings outlive the call and are NUL-terminated UTF-16.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    // SAFETY: `info` is fully initialised for the call above.
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        Ok(())
    } else {
        Err("Cannot open the system browser".into())
    }
}

#[cfg(not(windows))]
fn shell_execute(_url: &str) -> Result<()> {
    Err("Cannot open the system browser".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_767_sign_in_opens_the_browser_each_platform_supports() {
        // CONFORMANCE: REQ-PAP-339 / UT-PAP-767
        // COUNTEREXAMPLE: every non-macOS platform selects `xdg-open`, so on
        // Windows the spawn fails and sign-in aborts; or a URL is handed to a
        // shell that splits the OAuth query at `&`.
        assert_eq!(browser_opener("macos"), Some(BrowserOpener::MacOpen));
        assert_eq!(
            browser_opener("windows"),
            Some(BrowserOpener::WindowsShellExecute)
        );
        assert_eq!(browser_opener("linux"), Some(BrowserOpener::XdgOpen));
        for other in ["freebsd", "openbsd", "android", "ios", ""] {
            assert_eq!(browser_opener(other), None, "{other} refuses explicitly");
        }
        assert!(openable(
            "https://issuer.test/authorize?client_id=a&state=b&code_challenge=c"
        ));
        assert!(openable("http://127.0.0.1:4100/authorize?a=1&b=2"));
        for refused in [
            "file:///etc/passwd",
            "C:\\Windows\\notepad.exe",
            "javascript:alert(1)",
            "https://x.test/\u{0}",
            "https://x.test/a\nb",
            "",
        ] {
            assert!(!openable(refused), "{refused:?}");
        }
        let source = include_str!("oauth.rs");
        let opener = &source[source.find("async fn open_browser").unwrap()
            ..source.find("#[cfg(not(windows))]").unwrap()];
        assert!(
            !opener.contains("\"cmd\"")
                && !opener.contains("cmd.exe")
                && !opener.contains("\"start\""),
            "never through cmd"
        );
        assert!(opener.contains("ShellExecuteExW"));
    }

    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: a mismatched issuer/state or duplicate callback code is
    // exchanged, a metadata destination reaches loopback, or tokens lack expiry.
    #[test]
    fn ut_pap_612_oauth_callback_and_network_boundaries() {
        let metadata = Metadata {
            issuer: "https://issuer.test".into(),
            authorization_endpoint: String::new(),
            token_endpoint: String::new(),
            registration_endpoint: None,
            revocation_endpoint: None,
            authorization_response_iss_parameter_supported: true,
            client_id_metadata_document_supported: false,
        };
        let valid = Url::parse(
            "http://127.0.0.1/callback?state=expected&iss=https%3A%2F%2Fissuer.test&code=code",
        )
        .unwrap();
        assert_eq!(
            validate_callback(&valid, "/callback", "expected", &metadata)
                .unwrap()
                .as_str(),
            "code"
        );
        assert!(validate_callback(&valid, "/other", "expected", &metadata).is_err());
        assert!(validate_callback(&valid, "/callback", "wrong", &metadata).is_err());
        for query in [
            "state=expected&code=x",
            "state=expected&iss=https://wrong.test&code=x",
            "state=expected&iss=https://issuer.test&code=x&code=y",
            "state=expected&iss=https://issuer.test&error=access_denied",
        ] {
            assert!(validate_callback(
                &Url::parse(&format!("http://127.0.0.1/callback?{query}")).unwrap(),
                "/callback",
                "expected",
                &metadata
            )
            .is_err());
        }
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fc00::1",
            "::ffff:127.0.0.1",
            "198.18.0.1",
            "192.0.0.1",
            "192.88.99.1",
            "2001:db8::1",
            "64:ff9b::a00:1",
            "2002:0a00:0001::1",
            "3fff::1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()));
        }
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert_eq!(
            challenge_parameter(
                "Bearer resource_metadata=\"https://example.test/meta\", scope=\"read write\"",
                "scope"
            ),
            Some("read write".into())
        );
    }

    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: corrupt stored authorization makes disconnect impossible,
    // changed registration receives an old token, or cancelled flows publish.
    #[tokio::test]
    async fn ut_pap_612_disconnect_corrupt_records_and_cancelled_publication() {
        let vault = Arc::new(Vault::default());
        let client = OAuthClient::new(
            "https://resource.test/mcp",
            "0123456789abcdef0123456789abcdef",
            "remote",
            vault.clone(),
            OAuthConfig::default(),
        )
        .unwrap();
        vault
            .set(&client.identity, b"corrupt protected bytes")
            .unwrap();
        assert!(client.configured());
        assert!(client.load().is_err());
        let notice = client.disconnect().await.unwrap();
        assert!(notice.contains("Local authorization deleted"));
        assert!(notice.contains("not performed"));
        assert!(!client.configured());
        let stored = StoredToken {
            resource: client.resource.clone(),
            metadata: Metadata {
                issuer: "https://issuer.test".into(),
                authorization_endpoint: "https://issuer.test/auth".into(),
                token_endpoint: "https://issuer.test/token".into(),
                registration_endpoint: None,
                revocation_endpoint: None,
                authorization_response_iss_parameter_supported: false,
                client_id_metadata_document_supported: false,
            },
            client_id: "public-client".into(),
            access_token: "opaque-access-token".into(),
            refresh_token: Some("opaque-refresh-token".into()),
            expires_at: now() + 3600,
            scope: "read".into(),
        };
        assert!(client.save(&stored).is_err());
        assert!(!client.configured());
        let other = OAuthClient::new(
            &client.resource,
            "0123456789abcdef0123456789abcdef",
            "remote",
            vault.clone(),
            OAuthConfig {
                client_id: Some("changed-client".into()),
                client_metadata_url: None,
            },
        )
        .unwrap();
        vault
            .set(&other.identity, &serde_json::to_vec(&stored).unwrap())
            .unwrap();
        assert!(other.load().is_err());
        other.disconnect().await.unwrap();
        assert!(!other.configured());
    }

    #[derive(Default)]
    struct Vault(std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>);
    impl CredentialVault for Vault {
        fn set(
            &self,
            id: &CredentialIdentity,
            value: &[u8],
        ) -> std::result::Result<(), crate::plugins::credentials::VaultError> {
            self.0
                .lock()
                .unwrap()
                .insert(crate::plugins::credentials::account_for(id), value.to_vec());
            Ok(())
        }
        fn delete(
            &self,
            id: &CredentialIdentity,
        ) -> std::result::Result<(), crate::plugins::credentials::VaultError> {
            self.0
                .lock()
                .unwrap()
                .remove(&crate::plugins::credentials::account_for(id));
            Ok(())
        }
        fn configured(
            &self,
            id: &CredentialIdentity,
        ) -> std::result::Result<bool, crate::plugins::credentials::VaultError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .contains_key(&crate::plugins::credentials::account_for(id)))
        }
        fn read_for_launch(
            &self,
            id: &CredentialIdentity,
        ) -> std::result::Result<Option<Zeroizing<Vec<u8>>>, crate::plugins::credentials::VaultError>
        {
            Ok(self
                .0
                .lock()
                .unwrap()
                .get(&crate::plugins::credentials::account_for(id))
                .cloned()
                .map(Zeroizing::new))
        }
    }
    #[derive(Clone)]
    struct Fixture {
        origin: String,
        challenge: Arc<std::sync::Mutex<String>>,
        refreshes: Arc<std::sync::atomic::AtomicU64>,
    }
    async fn resource_metadata(
        axum::extract::State(f): axum::extract::State<Fixture>,
    ) -> axum::Json<Value> {
        axum::Json(
            json!({"resource":format!("{}/mcp",f.origin),"authorization_servers":[format!("{}/issuer",f.origin)],"scopes_supported":["read"]}),
        )
    }
    async fn auth_metadata(
        axum::extract::State(f): axum::extract::State<Fixture>,
    ) -> axum::Json<Value> {
        axum::Json(
            json!({"issuer":format!("{}/issuer",f.origin),"authorization_endpoint":format!("{}/authorize",f.origin),"token_endpoint":format!("{}/token",f.origin),"registration_endpoint":format!("{}/register",f.origin),"code_challenge_methods_supported":["S256"],"authorization_response_iss_parameter_supported":true}),
        )
    }
    async fn register(axum::Json(v): axum::Json<Value>) -> axum::Json<Value> {
        assert_eq!(v["token_endpoint_auth_method"], "none");
        assert_eq!(v["application_type"], "native");
        assert!(v["redirect_uris"][0]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:"));
        axum::Json(json!({"client_id":"fixture-client","token_endpoint_auth_method":"none"}))
    }
    async fn authorization(
        axum::extract::State(f): axum::extract::State<Fixture>,
        axum::extract::Query(q): axum::extract::Query<std::collections::BTreeMap<String, String>>,
    ) -> axum::response::Redirect {
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["scope"], "read");
        assert_eq!(q["resource"], format!("{}/mcp", f.origin));
        assert_eq!(q["client_id"], "fixture-client");
        *f.challenge.lock().unwrap() = q["code_challenge"].clone();
        let mut redirect = Url::parse(&q["redirect_uri"]).unwrap();
        redirect.query_pairs_mut().extend_pairs([
            ("state", q["state"].as_str()),
            ("code", "fixture-code"),
            ("iss", format!("{}/issuer", f.origin).as_str()),
        ]);
        axum::response::Redirect::to(redirect.as_str())
    }
    async fn token_response(
        axum::extract::State(f): axum::extract::State<Fixture>,
        axum::Form(q): axum::Form<std::collections::BTreeMap<String, String>>,
    ) -> axum::Json<Value> {
        assert_eq!(q["resource"], format!("{}/mcp", f.origin));
        assert_eq!(q["client_id"], "fixture-client");
        if q["grant_type"] == "authorization_code" {
            assert_eq!(q["code"], "fixture-code");
            assert_eq!(
                URL_SAFE_NO_PAD.encode(Sha256::digest(q["code_verifier"].as_bytes())),
                *f.challenge.lock().unwrap()
            );
            axum::Json(
                json!({"access_token":"access-one","refresh_token":"refresh-one","token_type":"Bearer","expires_in":3600,"scope":"read"}),
            )
        } else {
            assert_eq!(q["grant_type"], "refresh_token");
            assert_eq!(q["refresh_token"], "refresh-one");
            f.refreshes.fetch_add(1, Ordering::SeqCst);
            axum::Json(
                json!({"access_token":"access-two","refresh_token":"refresh-two","token_type":"Bearer","expires_in":3600,"scope":"read"}),
            )
        }
    }
    // CONFORMANCE: REQ-PAP-339 / IT-PAP-248
    // COUNTEREXAMPLE: a denied, forged or cancelled loopback callback exchanges
    // its code at the token endpoint or leaves authorization in the vault.
    #[tokio::test]
    async fn it_pap_248_oauth_callback_refusals_never_exchange_or_persist() {
        for case in [
            "denied",
            "state",
            "issuer",
            "missing-issuer",
            "duplicate",
            "cancelled",
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let fixture = Fixture {
                origin: format!("http://{}", listener.local_addr().unwrap()),
                challenge: Arc::new(std::sync::Mutex::new(String::new())),
                refreshes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            };
            let exchanges = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let counter = exchanges.clone();
            let router = axum::Router::new()
                .route("/.well-known/oauth-protected-resource/mcp", axum::routing::get(resource_metadata))
                .route("/.well-known/oauth-authorization-server/issuer", axum::routing::get(auth_metadata))
                .route("/token", axum::routing::post(move || {
                    let counter = counter.clone();
                    async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        axum::Json(json!({"access_token":"unexpected-token","token_type":"Bearer","expires_in":3600}))
                    }
                }))
                .with_state(fixture.clone());
            let server = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            let vault = Arc::new(Vault::default());
            let client = Arc::new(
                OAuthClient::new(
                    &format!("{}/mcp", fixture.origin),
                    "0123456789abcdef0123456789abcdef",
                    "refusal",
                    vault.clone(),
                    OAuthConfig {
                        client_id: Some("registered-fixture".into()),
                        client_metadata_url: None,
                    },
                )
                .unwrap(),
            );
            let cancel_client = client.clone();
            let issuer = format!("{}/issuer", fixture.origin);
            let (status_tx, status_rx) = tokio::sync::oneshot::channel();
            let result = tokio::time::timeout(
                Duration::from_secs(5),
                client.authorize_with_browser(move |url| async move {
                    let url = Url::parse(&url).unwrap();
                    let params = url
                        .query_pairs()
                        .into_owned()
                        .collect::<std::collections::BTreeMap<_, _>>();
                    assert_eq!(params["client_id"], "registered-fixture");
                    assert_eq!(params["code_challenge_method"], "S256");
                    let mut callback = Url::parse(&params["redirect_uri"]).unwrap();
                    callback.query_pairs_mut().append_pair(
                        "state",
                        if case == "state" {
                            "forged-state"
                        } else {
                            &params["state"]
                        },
                    );
                    if case != "missing-issuer" {
                        callback.query_pairs_mut().append_pair(
                            "iss",
                            if case == "issuer" {
                                "https://unrelated.example"
                            } else {
                                &issuer
                            },
                        );
                    }
                    if case == "denied" {
                        callback
                            .query_pairs_mut()
                            .append_pair("error", "access_denied");
                    } else {
                        callback
                            .query_pairs_mut()
                            .append_pair("code", "protected-fixture-code");
                    }
                    if case == "duplicate" {
                        callback
                            .query_pairs_mut()
                            .append_pair("code", "second-code");
                    }
                    if case == "cancelled" {
                        cancel_client.cancel();
                    }
                    let redirect_uri = params["redirect_uri"].clone();
                    let expected_state = params["state"].clone();
                    let issuer_for_task = issuer.clone();
                    tokio::spawn(async move {
                        let response = crate::http_client::client()
                            .get(callback)
                            .send()
                            .await
                            .unwrap();
                        let first_status = response.status().as_u16();
                        if case == "state" {
                            // REQ-PAP-339 / issue #1855: a forged/unrelated state gets 400 without
                            // aborting the listener; the subsequent genuine denial terminates it cleanly.
                            let mut follow_up = Url::parse(&redirect_uri).unwrap();
                            follow_up
                                .query_pairs_mut()
                                .append_pair("state", &expected_state)
                                .append_pair("iss", &issuer_for_task)
                                .append_pair("error", "access_denied");
                            let _ = crate::http_client::client().get(follow_up).send().await;
                        }
                        let _ = status_tx.send(first_status);
                    });
                    Ok(())
                }),
            )
            .await
            .unwrap();
            let error = result.unwrap_err();
            assert!(!error.contains("protected-fixture-code"), "case {case}");
            assert_eq!(
                status_rx.await.unwrap(),
                if case == "cancelled" { 200 } else { 400 },
                "case {case}"
            );
            assert_eq!(exchanges.load(Ordering::SeqCst), 0, "case {case}");
            assert!(!client.configured(), "case {case}");
            assert!(client.load().unwrap().is_none(), "case {case}");
            server.abort();
        }
    }

    // CONFORMANCE: REQ-PAP-339 / IT-PAP-248
    // COUNTEREXAMPLE: PKCE or resource binding is absent, concurrent expiry
    // rotates twice, a changed endpoint receives an old token, or disconnect
    // retains local authorization while claiming unsupported remote revocation.
    #[tokio::test]
    async fn it_pap_248_oauth_discovery_pkce_rotation_and_scope_identity() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fixture = Fixture {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            challenge: Arc::new(std::sync::Mutex::new(String::new())),
            refreshes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        };
        let router = axum::Router::new()
            .route(
                "/mcp",
                axum::routing::post(|| async { axum::http::StatusCode::UNAUTHORIZED }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                axum::routing::get(resource_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server/issuer",
                axum::routing::get(auth_metadata),
            )
            .route("/register", axum::routing::post(register))
            .route("/authorize", axum::routing::get(authorization))
            .route("/token", axum::routing::post(token_response))
            .with_state(fixture.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let vault = Arc::new(Vault::default());
        let resource = format!("{}/mcp", fixture.origin);
        let client = OAuthClient::new(
            &resource,
            "0123456789abcdef0123456789abcdef",
            "remote",
            vault.clone(),
            OAuthConfig::default(),
        )
        .unwrap();
        assert!(!client.configured());
        assert!(client.token().await.unwrap().is_none());
        tokio::time::timeout(
            Duration::from_secs(10),
            client.authorize_with_browser(|url| async move {
                tokio::spawn(async move {
                    crate::http_client::client().get(url).send().await.unwrap();
                });
                Ok(())
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(client.configured());
        assert_eq!(
            client.token().await.unwrap().unwrap().as_str(),
            "access-one"
        );
        let mut stored = client.load().unwrap().unwrap();
        assert_eq!(stored.resource, resource);
        assert_eq!(stored.metadata.issuer, format!("{}/issuer", fixture.origin));
        assert_eq!(stored.client_id, "fixture-client");
        assert_eq!(stored.scope, "read");
        assert_eq!(stored.refresh_token.as_deref(), Some("refresh-one"));
        stored.expires_at = 0;
        client.save(&stored).unwrap();
        let (one, two) = tokio::join!(client.token(), client.token());
        assert_eq!(one.unwrap().unwrap().as_str(), "access-two");
        assert_eq!(two.unwrap().unwrap().as_str(), "access-two");
        assert_eq!(fixture.refreshes.load(Ordering::SeqCst), 1);
        assert_eq!(
            client.load().unwrap().unwrap().refresh_token.as_deref(),
            Some("refresh-two")
        );
        let other = OAuthClient::new(
            &format!("{}/other", fixture.origin),
            "0123456789abcdef0123456789abcdef",
            "remote",
            vault.clone(),
            OAuthConfig::default(),
        )
        .unwrap();
        let sibling = OAuthClient::new(
            &resource,
            "fedcba9876543210fedcba9876543210",
            "remote",
            vault.clone(),
            OAuthConfig::default(),
        )
        .unwrap();
        assert!(other.token().await.unwrap().is_none());
        assert!(sibling.token().await.unwrap().is_none());
        assert!(client.disconnect().await.unwrap().contains("not performed"));
        assert!(!client.configured());
        assert!(client.token().await.is_err());
        server.abort();
    }

    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: a single malformed loopback request-target (e.g. `GET :bad`,
    // `GET @evil.com/cb`, or `POST /cb`) aborts OAuth sign-in instead of
    // replying 400 and keeping the callback listener alive.
    #[tokio::test]
    async fn ut_pap_612_malformed_callback_request_returns_400_and_continues() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let fixture = Fixture {
            origin: origin.clone(),
            challenge: Arc::new(std::sync::Mutex::new(String::new())),
            refreshes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        };
        let router = axum::Router::new()
            .route(
                "/mcp",
                axum::routing::post(|| async { axum::http::StatusCode::UNAUTHORIZED }),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                axum::routing::get(resource_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server/issuer",
                axum::routing::get(auth_metadata),
            )
            .route("/register", axum::routing::post(register))
            .route("/authorize", axum::routing::get(authorization))
            .route("/token", axum::routing::post(token_response))
            .with_state(fixture);
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let vault = Arc::new(Vault::default());
        let client = OAuthClient::new(
            &format!("{origin}/mcp"),
            "0123456789abcdef0123456789abcdef",
            "remote",
            vault,
            OAuthConfig::default(),
        )
        .unwrap();

        tokio::time::timeout(
            Duration::from_secs(10),
            client.authorize_with_browser(|url| async move {
                let auth_url = Url::parse(&url).unwrap();
                let params = auth_url
                    .query_pairs()
                    .into_owned()
                    .collect::<std::collections::BTreeMap<_, _>>();
                let redirect_uri = Url::parse(&params["redirect_uri"]).unwrap();
                let port = redirect_uri.port().unwrap();

                tokio::spawn(async move {
                    for raw_req in [
                        "GET :bad HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                        "GET @evil.example/oauth/callback HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                        "POST /oauth/callback HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
                    ] {
                        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                            .await
                            .unwrap();
                        stream.write_all(raw_req.as_bytes()).await.unwrap();
                        let mut resp = Vec::new();
                        stream.read_to_end(&mut resp).await.unwrap();
                        let resp_text = String::from_utf8_lossy(&resp);
                        assert!(
                            resp_text.starts_with("HTTP/1.1 400 Bad Request"),
                            "expected 400 for malformed callback {raw_req:?}, got: {resp_text}"
                        );
                    }
                    crate::http_client::client()
                        .get(auth_url)
                        .send()
                        .await
                        .unwrap();
                });
                Ok(())
            }),
        )
        .await
        .unwrap()
        .expect("sign-in must survive malformed probes and succeed on the genuine callback");
        assert_eq!(
            client.token().await.unwrap().unwrap().as_str(),
            "access-one"
        );
        server.abort();
    }
}
