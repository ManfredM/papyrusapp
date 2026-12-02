//! Remote connection boundary. REQ-PAP-339 / DET-PAP-334.
//!
//! A request is dispatched once. Recovery establishes a new connection and
//! discovers tools separately; it never replays a tool operation.
use super::{
    ConnectionPhase, DiscoveredTool, McpSession, RemoteMetadata, RuntimeFailure, RuntimeStage,
    StateReporter,
};
use crate::plugins::{credentials::DiagnosticRedactor, package::limits::MAX_MCP_TOOLS};
use async_trait::async_trait;
use futures::StreamExt;
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue},
    Client, Url,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::watch;
use zeroize::Zeroizing;

const MAX_BODY: usize = 16 * 1024 * 1024;
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const VERSIONS: &[&str] = &["2025-03-26", "2025-06-18", "2025-11-25"];

#[derive(Clone)]
pub struct RemoteLaunch {
    pub metadata: RemoteMetadata,
    pub secrets: BTreeMap<String, Zeroizing<String>>,
    pub oauth: Option<Arc<super::oauth::OAuthClient>>,
}

impl std::fmt::Debug for RemoteLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteLaunch").finish_non_exhaustive()
    }
}

pub fn reserved_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "host"
            | "content-length"
            | "content-type"
            | "accept"
            | "mcp-session-id"
            | "mcp-protocol-version"
            | "last-event-id"
            | "connection"
            | "transfer-encoding"
            | "cookie"
            | "proxy-authorization"
    )
}

pub fn safe_endpoint(endpoint: &str) -> String {
    Url::parse(endpoint)
        .map(|mut url| {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        })
        .unwrap_or_else(|_| "Invalid endpoint".into())
}

fn failure(stage: RuntimeStage, message: &str) -> RuntimeFailure {
    RuntimeFailure::new(
        if stage == RuntimeStage::Call {
            RuntimeStage::Indeterminate
        } else {
            stage
        },
        message,
    )
}

pub(super) struct RemoteSession {
    launch: RemoteLaunch,
    pinned_client: tokio::sync::Mutex<Option<Client>>,
    headers: HeaderMap,
    session: Mutex<Option<String>>,
    authorization: Mutex<Option<HeaderValue>>,
    version: Mutex<String>,
    next_id: AtomicU64,
    tools_changed: AtomicBool,
    cancelled: watch::Sender<bool>,
    tools: Vec<DiscoveredTool>,
}

impl RemoteSession {
    fn new(launch: RemoteLaunch) -> Result<Self, RuntimeFailure> {
        let mut headers = HeaderMap::new();
        for (name, value) in launch
            .metadata
            .headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .chain(launch.secrets.iter().map(|(n, v)| (n.as_str(), v.as_str())))
        {
            if reserved_header(name) {
                return Err(failure(
                    RuntimeStage::Handshake,
                    "Plugin overrides a reserved HTTP header",
                ));
            }
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| failure(RuntimeStage::Handshake, "Invalid HTTP credential header"))?;
            if headers.contains_key(&name) {
                return Err(failure(
                    RuntimeStage::Handshake,
                    "HTTP credential collides with a configured header",
                ));
            }
            let mut value = HeaderValue::from_str(value)
                .map_err(|_| failure(RuntimeStage::Handshake, "Invalid HTTP credential value"))?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        let (cancelled, _) = watch::channel(false);
        Ok(Self {
            launch,
            pinned_client: tokio::sync::Mutex::new(None),
            headers,
            session: Mutex::new(None),
            authorization: Mutex::new(None),
            version: Mutex::new("2025-11-25".into()),
            next_id: AtomicU64::new(1),
            tools_changed: AtomicBool::new(false),
            cancelled,
            tools: Vec::new(),
        })
    }

    async fn http_client(&self, stage: RuntimeStage) -> Result<Client, RuntimeFailure> {
        let mut guard = self.pinned_client.lock().await;
        if let Some(client) = guard.as_ref() {
            return Ok(client.clone());
        }
        let url = Url::parse(&self.launch.metadata.url)
            .map_err(|_| failure(stage, "Invalid remote MCP endpoint"))?;
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return Err(failure(
                stage,
                "Remote MCP URL contains forbidden information",
            ));
        }
        let host = url
            .host_str()
            .ok_or_else(|| failure(stage, "Remote MCP URL has no host"))?;
        let port = url
            .port_or_known_default()
            .ok_or_else(|| failure(stage, "Invalid remote MCP URL scheme"))?;
        let loopback = url.scheme() == "http"
            && (host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback()));
        if url.scheme() != "https" && !loopback {
            return Err(failure(
                RuntimeStage::Protocol,
                "Remote MCP endpoints must use HTTPS",
            ));
        }
        let addresses = tokio::net::lookup_host((host.trim_matches(['[', ']']), port))
            .await
            .map_err(|_| self.dispatch_failure(stage))?
            .collect::<Vec<_>>();
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|a| !super::oauth::public_ip(a.ip()) && !(loopback && a.ip().is_loopback()))
        {
            return Err(failure(
                RuntimeStage::Protocol,
                "Remote MCP endpoint cannot access a private or local network destination",
            ));
        }
        let client = crate::http_client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .connect_timeout(Duration::from_secs(10))
            .timeout(CALL_TIMEOUT)
            .build()
            .map_err(|_| {
                failure(
                    RuntimeStage::Handshake,
                    "Cannot create the HTTPS connection",
                )
            })?;
        *guard = Some(client.clone());
        Ok(client)
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        stage: RuntimeStage,
    ) -> Result<Value, RuntimeFailure> {
        let mut cancel = self.cancelled.subscribe();
        if *cancel.borrow() {
            return Err(failure(
                RuntimeStage::Transport,
                "Connection was stopped before dispatch; no operation was sent",
            ));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let dispatched = AtomicBool::new(false);
        let interrupted = || {
            if dispatched.load(Ordering::SeqCst) {
                self.dispatch_failure(stage)
            } else {
                failure(
                    RuntimeStage::Transport,
                    "Connection stopped before dispatch; no operation was sent",
                )
            }
        };
        let operation = async {
            let mut headers = self.headers.clone();
            let mut oauth_sensitive: Vec<Zeroizing<String>> = Vec::new();
            if let Some(oauth) = &self.launch.oauth {
                if let Some(token) = oauth
                    .token()
                    .await
                    .map_err(|message| failure(RuntimeStage::Authorization, &message))?
                {
                    if headers.contains_key("authorization") {
                        return Err(failure(
                            RuntimeStage::Authorization,
                            "Choose either OAuth or an Authorization header credential",
                        ));
                    }
                    let bearer = Zeroizing::new(format!("Bearer {}", token.as_str()));
                    let mut value = HeaderValue::from_str(bearer.as_str()).map_err(|_| {
                        failure(
                            RuntimeStage::Authorization,
                            "Invalid stored authorization token",
                        )
                    })?;
                    value.set_sensitive(true);
                    *self.authorization.lock().unwrap() = Some(value.clone());
                    headers.insert("authorization", value);
                    oauth_sensitive.push(bearer);
                    oauth_sensitive.push(token);
                }
            }
            let redactor = DiagnosticRedactor::new(
                self.launch
                    .secrets
                    .values()
                    .map(|v| v.as_str())
                    .flat_map(|v| {
                        let mut values = vec![v];
                        if let Some((prefix, token)) = v.split_once(' ') {
                            if prefix.eq_ignore_ascii_case("bearer") {
                                values.push(token);
                            }
                        }
                        values
                    })
                    .chain(oauth_sensitive.iter().map(|v| v.as_str())),
            );
            let client = self.http_client(stage).await?;
            let mut request = client
                .post(&self.launch.metadata.url)
                .headers(headers)
                .header("Accept", "application/json, text/event-stream")
                .header("MCP-Protocol-Version", self.version.lock().unwrap().clone())
                .json(&json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}));
            if let Some(session) = self.session.lock().unwrap().clone() {
                request = request.header("Mcp-Session-Id", session);
            }
            dispatched.store(true, Ordering::SeqCst);
            let response = request.send().await.map_err(|error| {
                if stage != RuntimeStage::Call
                    && error
                        .to_string()
                        .to_ascii_lowercase()
                        .contains("certificate")
                {
                    failure(
                        RuntimeStage::Protocol,
                        "TLS certificate validation failed. Check the service certificate.",
                    )
                } else {
                    self.dispatch_failure(stage)
                }
            })?;
            match response.status().as_u16() {
                401 | 403 => {
                    if let Some(oauth) = &self.launch.oauth {
                        oauth.challenge(
                            response
                                .headers()
                                .get("www-authenticate")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or(""),
                            response.status().as_u16() == 401,
                        );
                    }
                    return Err(failure(RuntimeStage::Authorization,"The service rejected authorization. Refresh the connection or sign in with the required access. This call was not replayed."));
                }
                404 => {
                    return Err(if stage == RuntimeStage::Call {
                        self.dispatch_failure(stage)
                    } else {
                        failure(
                            RuntimeStage::Protocol,
                            "The configured MCP endpoint was not found. Check its URL.",
                        )
                    })
                }
                429 => {
                    let mut error=failure(RuntimeStage::RateLimited,"The service rate limit was reached. Retry later; this call was not replayed.");
                    error.retry_after = response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| {
                            retry_after_seconds(v, time::OffsetDateTime::now_utc().unix_timestamp())
                        });
                    return Err(error);
                }
                code if !(200..300).contains(&code) => return Err(self.dispatch_failure(stage)),
                _ => {}
            }
            if let Some(session) = response.headers().get("mcp-session-id") {
                let session = session
                    .to_str()
                    .ok()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 1024
                            && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
                    })
                    .ok_or_else(|| {
                        failure(stage, "The service returned an invalid session identifier")
                    })?;
                *self.session.lock().unwrap() = Some(session.into());
            }
            let content_type = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if content_type == "text/event-stream" {
                let mut stream = response.bytes_stream();
                let mut buffer = Vec::new();
                let mut total = 0usize;
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|_| self.dispatch_failure(stage))?;
                    total = total.saturating_add(chunk.len());
                    if total > MAX_BODY {
                        return Err(failure(stage,"The MCP response exceeded the size limit; outcome may be indeterminate"));
                    }
                    buffer.extend_from_slice(&chunk);
                    while let Some((end, width)) = event_boundary(&buffer) {
                        let event = buffer.drain(..end + width).collect::<Vec<_>>();
                        if let Some(data) = event_data(&event)? {
                            let message: Value = serde_json::from_str(&data).map_err(|_| {
                                failure(stage, "Invalid MCP event; outcome may be indeterminate")
                            })?;
                            if message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
                                && message.get("id").is_none()
                                && message.get("method").and_then(Value::as_str)
                                    == Some("notifications/tools/list_changed")
                            {
                                self.tools_changed.store(true, Ordering::SeqCst);
                            }
                            if message.get("id") == Some(&json!(id)) {
                                return self.result(message, stage, &redactor);
                            }
                        }
                    }
                }
                Err(self.dispatch_failure(stage))
            } else if content_type == "application/json" {
                let mut bytes = Vec::new();
                let mut stream = response.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|_| self.dispatch_failure(stage))?;
                    if bytes.len().saturating_add(chunk.len()) > MAX_BODY {
                        return Err(failure(stage,"The MCP response exceeded the size limit; outcome may be indeterminate"));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
                    failure(stage, "Invalid MCP response; outcome may be indeterminate")
                })?;
                if value.get("id") != Some(&json!(id)) {
                    return Err(failure(
                        stage,
                        "MCP response identifier does not match; outcome may be indeterminate",
                    ));
                }
                self.result(value, stage, &redactor)
            } else {
                Err(failure(stage,"The service did not return a JSON or SSE MCP response; outcome may be indeterminate"))
            }
        };
        tokio::select! {
            result=tokio::time::timeout(CALL_TIMEOUT,operation) => result.unwrap_or_else(|_| Err(interrupted())),
            _=cancel.changed() => Err(interrupted()),
        }
    }

    fn result(
        &self,
        value: Value,
        stage: RuntimeStage,
        redactor: &DiagnosticRedactor,
    ) -> Result<Value, RuntimeFailure> {
        let encoded =
            serde_json::to_string(&value).map_err(|_| failure(stage, "Invalid MCP result"))?;
        let safe=redactor.redact_content(&encoded).ok_or_else(||failure(stage,"The result cannot be safely displayed with this short credential. Configure a longer credential before a new operation."))?;
        let value: Value = serde_json::from_str(&safe).map_err(|_| {
            failure(
                stage,
                "The result was refused because it contained protected credential data",
            )
        })?;
        if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(failure(stage, "Invalid MCP JSON-RPC version"));
        }
        if value.get("error").is_some() == value.get("result").is_some() {
            return Err(failure(
                stage,
                "MCP response must contain exactly one result or error",
            ));
        }
        if let Some(error) = value.get("error") {
            if error.get("code").and_then(Value::as_i64).is_none()
                || error.get("message").and_then(Value::as_str).is_none()
            {
                return Err(failure(stage, "Invalid MCP error response"));
            }
            return Err(RuntimeFailure::new(
                stage,
                redactor.redact("MCP request rejected", &error.to_string()),
            ));
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| failure(stage, "MCP response has no result"))
    }

    fn dispatch_failure(&self, stage: RuntimeStage) -> RuntimeFailure {
        failure(
            if stage == RuntimeStage::Call {
                RuntimeStage::Indeterminate
            } else {
                RuntimeStage::Transport
            },
            if stage == RuntimeStage::Call {
                "Remote tool outcome is indeterminate: the service may have completed the action, but its result was lost. Do not automatically repeat this call. Reconnect before a new operation."
            } else {
                "Cannot connect to the remote service. Check the network and endpoint, then retry."
            },
        )
    }

    async fn initialize(&mut self, reporter: &StateReporter) -> Result<(), RuntimeFailure> {
        reporter(ConnectionPhase::Handshaking);
        let initialized=self.request("initialize",json!({"protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"Papyrus", "version":env!("CARGO_PKG_VERSION")}}),RuntimeStage::Handshake).await?;
        let version=initialized.get("protocolVersion").and_then(Value::as_str).filter(|v| VERSIONS.contains(v))
            .ok_or_else(|| failure(RuntimeStage::Handshake,"The server selected an unsupported MCP protocol version. Supported: 2025-03-26, 2025-06-18, 2025-11-25."))?;
        *self.version.lock().unwrap() = version.into();
        let mut headers = self.headers.clone();
        if let Some(oauth) = &self.launch.oauth {
            if let Some(token) = oauth
                .token()
                .await
                .map_err(|m| failure(RuntimeStage::Authorization, &m))?
            {
                let mut value = HeaderValue::from_str(&format!("Bearer {}", token.as_str()))
                    .map_err(|_| {
                        failure(RuntimeStage::Authorization, "Invalid authorization token")
                    })?;
                value.set_sensitive(true);
                *self.authorization.lock().unwrap() = Some(value.clone());
                headers.insert("authorization", value);
            }
        }
        let client = self.http_client(RuntimeStage::Handshake).await?;
        let mut notification = client
            .post(&self.launch.metadata.url)
            .headers(headers)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", version)
            .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        if let Some(session) = self.session.lock().unwrap().clone() {
            notification = notification.header("Mcp-Session-Id", session);
        }
        let response = notification
            .send()
            .await
            .map_err(|_| self.dispatch_failure(RuntimeStage::Handshake))?;
        if !response.status().is_success() {
            return Err(failure(
                RuntimeStage::Handshake,
                "The server rejected MCP initialization",
            ));
        }
        reporter(ConnectionPhase::Discovering);
        if initialized
            .get("capabilities")
            .and_then(|v| v.get("tools"))
            .is_none()
        {
            return Ok(());
        }
        let mut cursor = None;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..MAX_MCP_TOOLS {
            let list = self
                .request(
                    "tools/list",
                    cursor
                        .as_ref()
                        .map(|c| json!({"cursor":c}))
                        .unwrap_or(json!({})),
                    RuntimeStage::Discovery,
                )
                .await?;
            let tools = list
                .get("tools")
                .and_then(Value::as_array)
                .ok_or_else(|| failure(RuntimeStage::Discovery, "Invalid MCP tool list"))?;
            if self.tools.len().saturating_add(tools.len()) > MAX_MCP_TOOLS {
                return Err(failure(
                    RuntimeStage::Discovery,
                    "The server advertised too many tools",
                ));
            }
            for tool in tools {
                let tool: rmcp::model::Tool = serde_json::from_value(tool.clone())
                    .map_err(|_| failure(RuntimeStage::Discovery, "Invalid MCP tool definition"))?;
                if self.tools.iter().any(|t| t.name == tool.name) {
                    return Err(failure(RuntimeStage::Discovery, "Duplicate MCP tool name"));
                }
                self.tools.push(super::connection::project_tool(&tool)?);
            }
            if list
                .get("nextCursor")
                .is_some_and(|v| !v.is_null() && !v.is_string())
            {
                return Err(failure(RuntimeStage::Discovery, "Invalid discovery cursor"));
            }
            cursor = list
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            let Some(next) = &cursor else {
                return Ok(());
            };
            if !seen.insert(next.clone()) {
                return Err(failure(
                    RuntimeStage::Discovery,
                    "The server repeated a discovery cursor",
                ));
            }
        }
        Err(failure(
            RuntimeStage::Discovery,
            "MCP discovery exceeded its page limit",
        ))
    }
}

fn retry_after_seconds(value: &str, now: i64) -> Option<u64> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds);
    }
    let format = time::format_description::parse_borrowed::<2>(
        "[weekday repr:short], [day] [month repr:short] [year] [hour]:[minute]:[second] GMT",
    )
    .ok()?;
    let date = time::PrimitiveDateTime::parse(value, &format)
        .ok()?
        .assume_utc();
    Some(date.unix_timestamp().saturating_sub(now).max(0) as u64)
}

fn event_boundary(bytes: &[u8]) -> Option<(usize, usize)> {
    [
        bytes.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)),
        bytes
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| (i, 4)),
        bytes.windows(2).position(|w| w == b"\r\r").map(|i| (i, 2)),
    ]
    .into_iter()
    .flatten()
    .min_by_key(|(i, _)| *i)
}
fn event_data(bytes: &[u8]) -> Result<Option<String>, RuntimeFailure> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| failure(RuntimeStage::Call, "Invalid UTF-8 MCP event"))?;
    let data = text
        .trim_start_matches('\u{feff}')
        .split(['\r', '\n'])
        .filter_map(|line| {
            line.strip_prefix("data:")
                .map(|v| v.strip_prefix(' ').unwrap_or(v))
        })
        .collect::<Vec<_>>();
    Ok((!data.is_empty()).then(|| data.join("\n")))
}

#[async_trait]
impl McpSession for RemoteSession {
    fn needs_rediscovery(&self) -> bool {
        self.tools_changed.swap(false, Ordering::SeqCst)
    }
    fn tools(&self) -> &[DiscoveredTool] {
        &self.tools
    }
    fn recovery(&self) -> Option<RemoteLaunch> {
        Some(self.launch.clone())
    }
    async fn call_tool(
        &self,
        tool: &str,
        arguments: &Value,
    ) -> Result<rmcp::model::CallToolResult, RuntimeFailure> {
        let result = self
            .request(
                "tools/call",
                json!({"name":tool,"arguments":arguments}),
                RuntimeStage::Call,
            )
            .await?;
        serde_json::from_value(result).map_err(|_| failure(RuntimeStage::Call,"Invalid tool result; outcome may be indeterminate. Do not repeat the action automatically."))
    }
    async fn close(&self, timeout: Duration) -> Result<(), RuntimeFailure> {
        self.cancelled.send_replace(true);
        let session = self.session.lock().unwrap().take();
        if let Some(session) = session {
            let mut headers = self.headers.clone();
            if let Some(value) = self.authorization.lock().unwrap().clone() {
                headers.insert("authorization", value);
            }
            if let Ok(client) = self.http_client(RuntimeStage::Shutdown).await {
                let request = client
                    .delete(&self.launch.metadata.url)
                    .headers(headers)
                    .header("Mcp-Session-Id", session)
                    .header("MCP-Protocol-Version", self.version.lock().unwrap().clone());
                // Session deletion is best-effort. Local cancellation already took effect.
                let _ =
                    tokio::time::timeout(timeout.min(Duration::from_secs(5)), request.send()).await;
            }
        }
        Ok(())
    }
}

pub(crate) async fn connect(
    launch: RemoteLaunch,
    reporter: StateReporter,
) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
    let mut session = RemoteSession::new(launch)?;
    tokio::time::timeout(Duration::from_secs(30), session.initialize(&reporter))
        .await
        .map_err(|_| {
            failure(
                RuntimeStage::Transport,
                "Remote connection timed out after 30 seconds",
            )
        })??;
    if session.needs_rediscovery() {
        return Err(failure(
            RuntimeStage::Transport,
            "Tools changed during discovery; reconnecting before publication",
        ));
    }
    Ok(Arc::new(session))
}

#[cfg(test)]
mod tests {
    use super::*;
    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: secrets appear in endpoint facts, reserved protocol headers
    // are writable, or CRLF and multi-line SSE records lose their JSON payload.
    #[test]
    fn ut_pap_612_remote_boundaries_and_sse_records() {
        assert_eq!(
            safe_endpoint("https://example.com/mcp?token=secret#secret"),
            "https://example.com/mcp"
        );
        for header in [
            "Host",
            "MCP-SESSION-ID",
            "Accept",
            "Cookie",
            "Content-Length",
        ] {
            assert!(reserved_header(header));
        }
        for header in ["Authorization", "X-Api-Key"] {
            assert!(!reserved_header(header));
        }
        assert_eq!(event_boundary(b"data: {}\r\n\r\n"), Some((8, 4)));
        assert_eq!(event_boundary(b"data: {}\n\n"), Some((8, 2)));
        assert_eq!(
            event_data(b":keepalive\ndata: {\ndata: }\n\n").unwrap(),
            Some("{\n}".into())
        );
        assert_eq!(event_data(b": keepalive\n\n").unwrap(), None);
        assert!(event_data(&[0xff]).is_err());
        assert!(VERSIONS.contains(&"2025-11-25"));
        assert!(!VERSIONS.contains(&"2026-07-28"));
        assert_eq!(retry_after_seconds("7", 0), Some(7));
        assert_eq!(retry_after_seconds("999999", 0), Some(999999));
        assert_eq!(
            retry_after_seconds("Wed, 21 Oct 2015 07:28:00 GMT", 1445412473),
            Some(7)
        );
        assert_eq!(
            retry_after_seconds("Wed, 21 Oct 2015 07:28:00 GMT", 1445412485),
            Some(0)
        );
        assert_eq!(retry_after_seconds("invalid", 0), None);
    }

    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: a cancelled unsent operation is called indeterminate,
    // malformed envelopes claim an explicit rejection, or secret fields leak.
    #[tokio::test]
    async fn ut_pap_612_result_envelopes_and_known_unsent_cancellation() {
        let session = RemoteSession::new(RemoteLaunch {
            metadata: RemoteMetadata {
                transport: super::super::RemoteTransport::StreamableHttp,
                url: "http://127.0.0.1:9/mcp".into(),
                headers: BTreeMap::new(),
                unsupported_reason: String::new(),
            },
            secrets: BTreeMap::new(),
            oauth: None,
        })
        .unwrap();
        let redactor = DiagnosticRedactor::new(["opaque-secret-token"]);
        assert_eq!(
            session
                .result(
                    json!({"jsonrpc":"2.0","id":1,"result":{"content":"opaque-secret-token"}}),
                    RuntimeStage::Call,
                    &redactor
                )
                .unwrap(),
            json!({"content":"[redacted]"})
        );
        for envelope in [
            json!({"jsonrpc":"2.0","id":1}),
            json!({"jsonrpc":"2.0","id":1,"result":{},"error":{"code":-1,"message":"refused"}}),
            json!({"jsonrpc":"2.0","id":1,"error":{"message":"no code"}}),
            json!({"jsonrpc":"1.0","id":1,"result":{}}),
        ] {
            assert_eq!(
                session
                    .result(envelope, RuntimeStage::Call, &redactor)
                    .unwrap_err()
                    .stage,
                RuntimeStage::Indeterminate
            );
        }
        let rejected = session.result(json!({"jsonrpc":"2.0","id":1,"error":{"code":-32600,"message":"opaque-secret-token"}}),RuntimeStage::Call,&redactor).unwrap_err();
        assert_eq!(rejected.stage, RuntimeStage::Call);
        assert!(!rejected.message.contains("opaque-secret-token"));
        session.close(Duration::from_millis(10)).await.unwrap();
        let cancelled = session
            .request("tools/call", json!({}), RuntimeStage::Call)
            .await
            .unwrap_err();
        assert_eq!(cancelled.stage, RuntimeStage::Transport);
        assert!(cancelled.message.contains("no operation was sent"));
    }

    #[derive(Clone)]
    struct Fixture {
        calls: Arc<AtomicU64>,
        fail: Arc<std::sync::atomic::AtomicBool>,
        sse: bool,
        version: String,
        changes: Arc<AtomicBool>,
        initializations: Arc<AtomicU64>,
        arguments: Arc<std::sync::Mutex<Option<Value>>>,
    }
    async fn fixture_rpc(
        axum::extract::State(state): axum::extract::State<Fixture>,
        axum::Json(message): axum::Json<Value>,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let result = match message["method"].as_str().unwrap_or("") {
            "initialize" => {
                state.initializations.fetch_add(1, Ordering::SeqCst);
                json!({"protocolVersion":state.version,"capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}})
            }
            "notifications/initialized" => return axum::http::StatusCode::ACCEPTED.into_response(),
            "tools/list" => {
                json!({"tools":[{"name":"increment","title":"Increment","description":"Fixture counter","inputSchema":{"type":"object","properties":{}},"outputSchema":{"type":"object"},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":true},"icons":[],"_meta":{"fixture":true},"execution":{"taskSupport":"forbidden"}}]})
            }
            "tools/call" => {
                *state.arguments.lock().unwrap() = Some(message["params"]["arguments"].clone());
                let value = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
                if state.fail.load(Ordering::SeqCst) {
                    return (
                        [("content-type", "text/event-stream")],
                        ": response lost after execution\n\n",
                    )
                        .into_response();
                }
                json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":{"counter":value},"isError":false,"_meta":{"fixture":true}})
            }
            _ => json!({}),
        };
        let response = json!({"jsonrpc":"2.0","id":id,"result":result});
        if state.sse {
            (
                [("content-type", "text/event-stream")],
                format!("{}event: message\r\ndata: {response}\r\n\r\n", if message["method"] == "tools/call" && state.changes.swap(false, Ordering::SeqCst) { "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n" } else { "" }),
            )
                .into_response()
        } else {
            axum::Json(response).into_response()
        }
    }

    // CONFORMANCE: REQ-PAP-339 / IT-PAP-248
    // COUNTEREXAMPLE: a rejected or malformed response dispatches the operation
    // twice, follows a redirect with the protected header, or leaks its payload.
    #[tokio::test]
    async fn it_pap_248_http_failure_matrix_never_replays_or_follows_redirects() {
        use axum::response::IntoResponse;
        for case in [
            "401", "403", "404", "429", "500", "redirect", "json", "id", "sse", "media",
        ] {
            let calls = Arc::new(AtomicU64::new(0));
            let redirects = Arc::new(AtomicU64::new(0));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let count = calls.clone();
            let trap = redirects.clone();
            let router = axum::Router::new()
                .route("/trap", axum::routing::any(move || {
                    let trap = trap.clone();
                    async move { trap.fetch_add(1, Ordering::SeqCst); "unexpected" }
                }))
                .route("/mcp", axum::routing::post(move |headers: axum::http::HeaderMap, axum::Json(message): axum::Json<Value>| {
                    let count = count.clone();
                    async move {
                        assert_eq!(headers["x-api-key"], "protected-fixture-credential");
                        let id = message.get("id").cloned().unwrap_or(Value::Null);
                        match message["method"].as_str().unwrap() {
                            "initialize" => axum::Json(json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"matrix","version":"1"}}})).into_response(),
                            "notifications/initialized" => axum::http::StatusCode::ACCEPTED.into_response(),
                            "tools/list" => axum::Json(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"once","inputSchema":{"type":"object"}}]}})).into_response(),
                            "tools/call" => {
                                count.fetch_add(1, Ordering::SeqCst);
                                match case {
                                    "401" | "403" | "404" | "429" | "500" => (axum::http::StatusCode::from_u16(case.parse().unwrap()).unwrap(), [("retry-after", "7")], "protected-fixture-credential must not enter diagnostics").into_response(),
                                    "redirect" => (axum::http::StatusCode::TEMPORARY_REDIRECT, [("location", format!("http://{address}/trap"))]).into_response(),
                                    "json" => ([("content-type", "application/json")], "{protected-fixture-credential").into_response(),
                                    "id" => axum::Json(json!({"jsonrpc":"2.0","id":9999,"result":{"content":[]}})).into_response(),
                                    "sse" => ([("content-type", "text/event-stream")], "data: {\"jsonrpc\":\"2.0\",\"id\":").into_response(),
                                    "media" => ([("content-type", "text/html")], "protected-fixture-credential").into_response(),
                                    _ => unreachable!(),
                                }
                            }
                            _ => panic!("unexpected method"),
                        }
                    }
                }));
            let server = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            let session = connect(
                RemoteLaunch {
                    metadata: RemoteMetadata {
                        transport: super::super::RemoteTransport::StreamableHttp,
                        url: format!("http://{address}/mcp"),
                        headers: BTreeMap::new(),
                        unsupported_reason: String::new(),
                    },
                    secrets: BTreeMap::from([(
                        "x-api-key".into(),
                        Zeroizing::new("protected-fixture-credential".into()),
                    )]),
                    oauth: None,
                },
                Arc::new(|_| {}),
            )
            .await
            .unwrap();
            let error = session.call_tool("once", &json!({})).await.unwrap_err();
            assert_eq!(
                error.stage,
                match case {
                    "401" | "403" => RuntimeStage::Authorization,
                    "429" => RuntimeStage::RateLimited,
                    _ => RuntimeStage::Indeterminate,
                },
                "case {case}"
            );
            assert_eq!(
                error.retry_after,
                if case == "429" { Some(7) } else { None }
            );
            assert!(
                !error.message.contains("protected-fixture-credential"),
                "case {case}"
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1, "case {case}");
            assert_eq!(redirects.load(Ordering::SeqCst), 0, "case {case}");
            server.abort();
        }
    }

    // CONFORMANCE: REQ-PAP-339 / IT-PAP-248
    // COUNTEREXAMPLE: a lost result increments the external counter twice,
    // rediscovery resurrects a disabled server, or JSON/SSE loses tool fields.
    #[tokio::test]
    async fn it_pap_248_http_versions_results_and_indeterminate_recovery() {
        for version in VERSIONS {
            for sse in [false, true] {
                let state = Fixture {
                    calls: Arc::new(AtomicU64::new(0)),
                    fail: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    sse,
                    version: (*version).into(),
                    changes: Arc::new(AtomicBool::new(false)),
                    initializations: Arc::new(AtomicU64::new(0)),
                    arguments: Arc::new(std::sync::Mutex::new(None)),
                };
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let router = axum::Router::new()
                    .route("/mcp", axum::routing::post(fixture_rpc))
                    .with_state(state.clone());
                let server = tokio::spawn(async move {
                    axum::serve(listener, router).await.unwrap();
                });
                let launch = RemoteLaunch {
                    metadata: RemoteMetadata {
                        transport: super::super::RemoteTransport::StreamableHttp,
                        url: format!("http://{address}/mcp"),
                        headers: BTreeMap::new(),
                        unsupported_reason: String::new(),
                    },
                    secrets: BTreeMap::new(),
                    oauth: None,
                };
                let supervisor = Arc::new(super::super::McpSupervisor::new(Arc::new(
                    super::super::RmcpConnector,
                )));
                let key = super::super::ServerRouteKey {
                    installation_id: "0123456789abcdef0123456789abcdef".into(),
                    server_id: "fixture".into(),
                };
                supervisor.start_remote(super::super::RuntimeLaunch {
                    installation_id: key.installation_id.clone(),
                    server_id: key.server_id.clone(),
                    content_id: "content".into(),
                    generation: 1,
                    connection: super::super::RuntimeConnection::Remote(launch),
                });
                tokio::time::timeout(Duration::from_secs(5), async {
                    while supervisor.routes().is_empty() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                let route = supervisor.routes().remove(0);
                assert_eq!(route.tool_name, "increment");
                assert_eq!(route.title.as_deref(), Some("Increment"));
                assert_eq!(route.description.as_deref(), Some("Fixture counter"));
                assert_eq!(route.input_schema, json!({"type":"object","properties":{}}));
                assert_eq!(route.output_schema, Some(json!({"type":"object"})));
                assert_eq!(
                    route.annotations,
                    Some(
                        json!({"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":true})
                    )
                );
                assert_eq!(route.icons, Some(json!([])));
                assert_eq!(route.meta, Some(json!({"fixture":true})));
                let snapshot = crate::plugins::authoring::PluginAuthoringSnapshot::assemble(
                    1,
                    vec![],
                    Arc::clone(&supervisor),
                );
                // CONFORMANCE: REQ-PAP-043 / IT-PAP-248
                // COUNTEREXAMPLE: the JSON string wrapper reaches the wire,
                // invalid wrappers increment counters, or whitespace disguises
                // a repeated operation whose outcome is indeterminate.
                let telemetry_before = supervisor.telemetry();
                for invalid in [
                    json!({}),
                    json!({"arguments_json":"[]"}),
                    json!({"arguments_json":"{}", "extra":true}),
                ] {
                    assert!(snapshot
                        .call_mcp(&route.external_name, &invalid)
                        .await
                        .unwrap_err()
                        .starts_with("MCP "));
                    assert_eq!(state.calls.load(Ordering::SeqCst), 0);
                    assert_eq!(supervisor.telemetry(), telemetry_before);
                }
                let result = supervisor.call(&route, &json!({})).await.unwrap();
                assert_eq!(
                    serde_json::to_value(result).unwrap(),
                    json!({"content":[{"type":"text","text":"1"}],"structuredContent":{"counter":1},"isError":false,"_meta":{"fixture":true}})
                );
                state.fail.store(true, Ordering::SeqCst);
                let original_arguments = json!({"null":null,"empty":"","unicode":"Grüße 日本語","array":[],"object":{},"integer":123456789,"float":0.125,"nested":[{"x":false}],"default":"user property"});
                let error = snapshot
                    .call_mcp(
                        &route.external_name,
                        &json!({"arguments_json":original_arguments.to_string()}),
                    )
                    .await
                    .unwrap_err();
                assert!(error.contains("indeterminate"));
                assert_eq!(
                    *state.arguments.lock().unwrap(),
                    Some(original_arguments.clone())
                );
                assert_eq!(state.calls.load(Ordering::SeqCst), 2);
                // Recovery may finish quickly; a repeated model operation is still blocked.
                assert!(snapshot
                    .call_mcp(&route.external_name, &json!({"arguments_json":serde_json::to_string_pretty(&original_arguments).unwrap()}))
                    .await
                    .unwrap_err()
                    .contains("not repeated"));
                assert_eq!(state.calls.load(Ordering::SeqCst), 2);
                let expected_calls = if sse {
                    tokio::time::timeout(Duration::from_secs(5), async {
                        while supervisor.routes().is_empty() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    state.fail.store(false, Ordering::SeqCst);
                    state.changes.store(true, Ordering::SeqCst);
                    let fresh_route = supervisor.routes().remove(0);
                    let result = supervisor.call(&fresh_route, &json!({})).await.unwrap();
                    assert_eq!(result.structured_content, Some(json!({"counter":3})));
                    tokio::time::timeout(Duration::from_secs(5), async {
                        while state.initializations.load(Ordering::SeqCst) < 3
                            || supervisor.routes().is_empty()
                        {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await
                    .unwrap();
                    assert_eq!(
                        state.calls.load(Ordering::SeqCst),
                        3,
                        "tool-change recovery must not replay the successful operation"
                    );
                    3
                } else {
                    2
                };
                supervisor.disable(&key).await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert!(supervisor.routes().is_empty());
                assert!(snapshot.tool_specs().is_empty());
                assert_eq!(state.calls.load(Ordering::SeqCst), expected_calls);
                server.abort();
            }
        }
    }
}
