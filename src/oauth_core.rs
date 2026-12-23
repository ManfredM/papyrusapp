//! Shared hardened browser OAuth 2.0 / PKCE helpers (REQ-PAP-474, SYS-PAP-271).
//!
//! Provides DNS-pinned `.no_proxy()` HTTP clients, RFC 7636 PKCE (`S256`),
//! platform-native system browser handoff, and a resilient `127.0.0.1` loopback
//! callback listener without modifying `src/plugins/mcp/oauth.rs`.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::watch,
};
use zeroize::Zeroizing;

pub const BROWSER_OPEN_FAILED: &str = "Cannot open the system browser";
const MAX_CALLBACK_BYTES: usize = 8192;

/// Cryptographically secure URL-safe base64 string (no padding), zeroized on drop.
pub fn random_urlsafe(num_bytes: usize) -> Result<Zeroizing<String>, String> {
    let mut bytes = vec![0u8; num_bytes];
    getrandom::fill(&mut bytes).map_err(|_| "Secure randomness is unavailable".to_string())?;
    let encoded = URL_SAFE_NO_PAD.encode(&bytes);
    bytes.iter_mut().for_each(|b| *b = 0);
    Ok(Zeroizing::new(encoded))
}

/// RFC 7636 `S256` PKCE code challenge.
pub fn pkce_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Rejects private, loopback, link-local, CGNAT, documentation, multicast,
/// unspecified, ULA, and IPv4-mapped non-public addresses.
pub fn public_ip(ip: IpAddr) -> bool {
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

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim_matches(['[', ']']);
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed
            .parse::<IpAddr>()
            .is_ok_and(|addr| addr.is_loopback())
}

/// Resolves and pins a discovery/token/revocation URL with `.no_proxy()` and
/// redirects disabled so neither DNS rebinding nor ambient proxies can reach
/// private-network or metadata endpoints.
pub async fn pinned_http_client(
    endpoint: &str,
    allow_loopback: bool,
) -> Result<reqwest::Client, String> {
    let url = Url::parse(endpoint).map_err(|_| "Invalid authorization endpoint".to_string())?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("Authorization URL contains forbidden information".into());
    }
    let host = url.host_str().ok_or("Authorization URL has no host")?;
    let port = url
        .port_or_known_default()
        .ok_or("Invalid authorization URL scheme")?;
    let loopback = allow_loopback && url.scheme() == "http" && is_loopback_host(host);
    if url.scheme() != "https" && !loopback {
        return Err("Authorization endpoints must use HTTPS".into());
    }
    let lookup_host = host.trim_matches(['[', ']']);
    let addresses = tokio::net::lookup_host((lookup_host, port))
        .await
        .map_err(|_| "Cannot resolve the authorization service".to_string())?
        .collect::<Vec<_>>();
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|addr| !public_ip(addr.ip()) && !(loopback && addr.ip().is_loopback()))
    {
        return Err(
            "Authorization endpoint cannot access a private or local network destination".into(),
        );
    }
    crate::http_client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(lookup_host, &addresses)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "Cannot create the authorization connection".into())
}

/// Only an absolute `http://` or `https://` URL free of control characters may
/// be passed to the operating system browser opener as a single argument.
pub fn is_openable_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c == '\0' || c.is_control())
}

pub async fn open_system_browser(url: &str) -> Result<(), String> {
    if !is_openable_url(url) {
        return Err(BROWSER_OPEN_FAILED.into());
    }
    let program = match std::env::consts::OS {
        "macos" => "/usr/bin/open",
        "linux" => "xdg-open",
        "windows" => {
            let url = url.to_owned();
            return tokio::task::spawn_blocking(move || shell_execute(&url))
                .await
                .map_err(|_| BROWSER_OPEN_FAILED.to_string())?;
        }
        _ => return Err(BROWSER_OPEN_FAILED.into()),
    };
    tokio::process::Command::new(program)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map_err(|_| BROWSER_OPEN_FAILED.to_string())
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(BROWSER_OPEN_FAILED.into())
            }
        })
}

#[cfg(windows)]
fn shell_execute(url: &str) -> Result<(), String> {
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
        Err(BROWSER_OPEN_FAILED.into())
    }
}

#[cfg(not(windows))]
fn shell_execute(_url: &str) -> Result<(), String> {
    Err(BROWSER_OPEN_FAILED.into())
}

#[derive(Debug, Clone)]
pub struct LoopbackCallback {
    pub query: BTreeMap<String, String>,
}

impl Drop for LoopbackCallback {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        for value in self.query.values_mut() {
            value.zeroize();
        }
    }
}

pub struct LoopbackServer {
    listener: TcpListener,
    port: u16,
    expected_path: &'static str,
}

impl LoopbackServer {
    pub async fn bind(expected_path: &'static str) -> Result<(Self, String), String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| "Cannot open the local sign-in callback listener".to_string())?;
        let port = listener
            .local_addr()
            .map_err(|_| "Cannot read the local sign-in callback port".to_string())?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}{expected_path}");
        Ok((
            Self {
                listener,
                port,
                expected_path,
            },
            redirect_uri,
        ))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    async fn send_response(
        stream: &mut tokio::net::TcpStream,
        status: &str,
        content_type: &str,
        body: &str,
    ) {
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    /// Waits for a valid `GET <expected_path>?...` callback on `127.0.0.1:<port>`.
    /// Malformed or unrelated requests receive `400 Bad Request` and listening continues.
    pub async fn wait_for_callback(
        self,
        mut cancel: watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<LoopbackCallback, String> {
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            let accept_res = tokio::select! {
                _ = &mut deadline => return Err("Sign-in timed out before the browser returned.".into()),
                _ = cancel.changed() => {
                    if *cancel.borrow() {
                        return Err("Sign-in was cancelled.".into());
                    }
                    continue;
                }
                res = self.listener.accept() => res,
            };
            let (mut stream, _) = match accept_res {
                Ok(pair) => pair,
                Err(_) => return Err("Local sign-in callback failed.".into()),
            };
            let mut bytes = Zeroizing::new(Vec::new());
            let read_res = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let mut chunk = [0u8; 1024];
                    let n = stream.read(&mut chunk).await.map_err(|_| ())?;
                    if n == 0 {
                        return Err(());
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                    if bytes.len() > MAX_CALLBACK_BYTES {
                        return Err(());
                    }
                    if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                        return Ok(());
                    }
                }
            })
            .await;
            if !matches!(read_res, Ok(Ok(()))) {
                Self::send_response(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain; charset=utf-8",
                    "Bad Request",
                )
                .await;
                continue;
            }
            let text = match std::str::from_utf8(&bytes) {
                Ok(t) => t,
                Err(_) => {
                    Self::send_response(
                        &mut stream,
                        "400 Bad Request",
                        "text/plain; charset=utf-8",
                        "Bad Request",
                    )
                    .await;
                    continue;
                }
            };
            let mut line_parts = text.lines().next().unwrap_or("").split_whitespace();
            let method = line_parts.next().unwrap_or("");
            let target = line_parts.next().unwrap_or("");
            let version = line_parts.next().unwrap_or("");
            if method != "GET"
                || !target.starts_with('/')
                || line_parts.next().is_some()
                || !matches!(version, "HTTP/1.1" | "HTTP/1.0")
            {
                Self::send_response(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain; charset=utf-8",
                    "Bad Request",
                )
                .await;
                continue;
            }
            let parsed = match Url::parse(&format!("http://127.0.0.1:{}{}", self.port, target)) {
                Ok(u) if u.path() == self.expected_path => u,
                _ => {
                    Self::send_response(
                        &mut stream,
                        "400 Bad Request",
                        "text/plain; charset=utf-8",
                        "Bad Request",
                    )
                    .await;
                    continue;
                }
            };
            let mut query = BTreeMap::new();
            for (k, v) in parsed.query_pairs() {
                query.insert(k.into_owned(), v.into_owned());
            }
            Self::send_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                "<!doctype html><html><head><meta charset=\"utf-8\"><title>Papyrus</title></head>\
                 <body style=\"font-family:system-ui,sans-serif;padding:2rem;line-height:1.5\">\
                 <h1>Sign-in received</h1>\
                 <p>You can close this tab and return to Papyrus.</p>\
                 </body></html>",
            )
            .await;
            return Ok(LoopbackCallback { query });
        }
    }
}

/// Constant-time byte comparison for OAuth `state` validation.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
