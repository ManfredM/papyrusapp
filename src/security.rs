//! Security layer (SYS-PAP-002): Host validation (DET-PAP-002), Origin
//! validation (DET-PAP-003), and session token auth (DET-PAP-004).
//!
//! Defense in depth per DD-001: loopback binding, Host allow-list (DNS
//! rebinding), Origin allow-list (cross-origin abuse), bearer token (CSRF).

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

fn reject(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": code, "message": message }))).into_response()
}

/// DET-PAP-002: accept exactly the loopback host forms
/// `127.0.0.1`, `localhost`, `[::1]`/`::1`, each with optional numeric port.
pub fn host_is_local(host: &str) -> bool {
    let host = host.trim();
    if host.is_empty() {
        return false;
    }
    if host == "::1" {
        return true;
    }
    let bare = if let Some(rest) = host.strip_prefix('[') {
        let Some((addr, port)) = rest.split_once(']') else {
            return false;
        };
        match port.strip_prefix(':') {
            Some(p) if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) => return false,
            Some(_) => {}
            None if !port.is_empty() => return false,
            None => {}
        }
        addr
    } else {
        match host.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
            Some(_) => return false,
            None => host,
        }
    };
    let bare = bare.to_ascii_lowercase();
    bare == "127.0.0.1" || bare == "localhost" || bare == "::1"
}

/// DET-PAP-002 (issue #2008): verify a loopback `Host` also matches the bound listener port.
/// When `bound_port` is `None` (unpinned test routers), preserve port-agnostic behavior.
/// When `Some(expected)` is set, an omitted port is admitted only when `expected == 80`.
pub fn host_is_local_for_port(host: &str, bound_port: Option<u16>) -> bool {
    if !host_is_local(host) {
        return false;
    }
    let Some(expected) = bound_port else {
        return true;
    };
    let host = host.trim();
    if host == "::1" {
        return expected == 80;
    }
    let port_part = if let Some(rest) = host.strip_prefix('[') {
        rest.split_once("]:").map(|(_, port)| port)
    } else {
        host.rsplit_once(':').map(|(_, port)| port)
    };
    match port_part {
        Some(port) => port.parse::<u16>() == Ok(expected),
        None => expected == 80,
    }
}

/// DET-PAP-003: absent Origin passes; present Origin must be an
/// `http://` loopback origin. `null` and everything else is rejected.
pub fn origin_is_allowed(origin: Option<&str>) -> bool {
    origin_is_allowed_for_port(origin, None)
}

/// DET-PAP-003 (issue #2008): verify an absent `Origin` passes or a present
/// `http://` loopback origin matches the bound listener port.
pub fn origin_is_allowed_for_port(origin: Option<&str>, bound_port: Option<u16>) -> bool {
    match origin {
        None => true,
        Some(o) => match o.strip_prefix("http://") {
            Some(rest) => {
                !rest.is_empty() && !rest.contains('/') && host_is_local_for_port(rest, bound_port)
            }
            None => false,
        },
    }
}

/// Session token with 256 bits of OS-CSPRNG entropy (DET-PAP-004).
pub struct SessionToken(String);

impl SessionToken {
    pub fn generate() -> Self {
        let mut buf = [0u8; 32];
        getrandom::fill(&mut buf).expect("OS random number generator unavailable");
        let mut s = String::with_capacity(64);
        for b in buf {
            use std::fmt::Write;
            write!(s, "{b:02x}").expect("writing to String cannot fail");
        }
        SessionToken(s)
    }

    /// Reconstruct a session token carried across a graceful relaunch
    /// (DET-PAP-108 / DD-079). Accepts only the exact 64-lowercase-hex shape
    /// `generate` produces, so a malformed carried value degrades to a fresh
    /// token rather than a weak or short one. Returns `None` otherwise.
    pub fn from_carried(carried: String) -> Option<Self> {
        let well_shaped = carried.len() == 64
            && carried
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        well_shaped.then_some(SessionToken(carried))
    }

    /// Constant-time comparison: no early exit on mismatch.
    pub fn verify(&self, presented: &str) -> bool {
        let a = self.0.as_bytes();
        let b = presented.as_bytes();
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Middleware: reject requests whose Host header is not loopback (403).
pub async fn require_local_host(req: Request, next: Next) -> Response {
    require_local_host_for_port(State(None), req, next).await
}

/// Middleware (issue #2008): reject requests whose Host header does not match loopback + bound port (403).
pub async fn require_local_host_for_port(
    State(bound_port): State<Option<u16>>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    match host {
        Some(h) if host_is_local_for_port(h, bound_port) => next.run(req).await,
        _ => reject(
            StatusCode::FORBIDDEN,
            "forbidden_host",
            "Host header is not a local host",
        ),
    }
}

/// Middleware: reject requests carrying a non-loopback Origin header (403).
pub async fn require_local_origin(req: Request, next: Next) -> Response {
    require_local_origin_for_port(State(None), req, next).await
}

/// Middleware (issue #2008): reject requests carrying a non-loopback or wrong-port Origin header (403).
pub async fn require_local_origin_for_port(
    State(bound_port): State<Option<u16>>,
    req: Request,
    next: Next,
) -> Response {
    if req.headers().contains_key(header::ORIGIN) {
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        let allowed = matches!(origin, Some(o) if origin_is_allowed_for_port(Some(o), bound_port));
        if !allowed {
            return reject(
                StatusCode::FORBIDDEN,
                "forbidden_origin",
                "Origin is not a local origin",
            );
        }
    }
    next.run(req).await
}

/// Middleware: require `Authorization: Bearer <session token>` (401).
pub async fn require_token(
    State(token): State<Arc<SessionToken>>,
    req: Request,
    next: Next,
) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| token.verify(t))
        .unwrap_or(false);
    if ok {
        next.run(req).await
    } else {
        reject(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Missing or invalid session token",
        )
    }
}

/// Dictation tickets (DET-PAP-154, REQ-PAP-165, DD-116).
///
/// A browser `WebSocket` cannot carry the `Authorization` header the bearer
/// check above requires, so the dictation stream is admitted by a ticket:
/// 32 random bytes minted through the bearer-authenticated API, valid for
/// seconds, consumed on first presentation whether or not it validates —
/// a replay of an expired ticket learns nothing, and a raced double-present
/// admits at most one. Never placed in a URL: URLs are recorded in places
/// headers are not.
pub struct DictationTickets {
    pending: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
}

/// A ticket outlives only the upgrade instant it exists for.
const TICKET_TTL: std::time::Duration = std::time::Duration::from_secs(10);

impl Default for DictationTickets {
    fn default() -> Self {
        Self::new()
    }
}

impl DictationTickets {
    pub fn new() -> Self {
        Self {
            pending: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    pub fn mint(&self) -> String {
        self.mint_at(std::time::Instant::now())
    }

    pub fn consume(&self, ticket: &str) -> bool {
        self.consume_at(ticket, std::time::Instant::now())
    }

    /// Clock-explicit core, so UT-PAP-194 can prove the TTL without waiting.
    fn mint_at(&self, now: std::time::Instant) -> String {
        let mut buf = [0u8; 32];
        getrandom::fill(&mut buf).expect("OS random number generator unavailable");
        let mut ticket = String::with_capacity(64);
        for byte in buf {
            use std::fmt::Write;
            write!(ticket, "{byte:02x}").expect("writing to String cannot fail");
        }
        let mut pending = self.pending.lock().expect("ticket lock poisoned");
        // Minting prunes: the map never outgrows live intent.
        pending.retain(|_, minted| now.duration_since(*minted) <= TICKET_TTL);
        pending.insert(ticket.clone(), now);
        ticket
    }

    fn consume_at(&self, ticket: &str, now: std::time::Instant) -> bool {
        let mut pending = self.pending.lock().expect("ticket lock poisoned");
        // Remove-on-presentation: consumed whether or not it is fresh.
        match pending.remove(ticket) {
            Some(minted) => now.duration_since(minted) <= TICKET_TTL,
            None => false,
        }
    }

    #[cfg(test)]
    fn pending_count(&self) -> usize {
        self.pending.lock().expect("ticket lock poisoned").len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UT-PAP-001 (traces to DET-PAP-002)
    #[test]
    fn ut_pap_001_host_validation_accepts_loopback_hosts() {
        for host in [
            "127.0.0.1",
            "127.0.0.1:7407",
            "localhost",
            "localhost:7407",
            "LOCALHOST",
            "[::1]",
            "[::1]:7407",
            "::1",
        ] {
            assert!(host_is_local(host), "host should be accepted: {host}");
        }
    }

    /// UT-PAP-002 (traces to DET-PAP-002)
    #[test]
    fn ut_pap_002_host_validation_rejects_foreign_hosts() {
        for host in [
            "evil.example",
            "evil.example:7407",
            "192.168.1.10",
            "127.0.0.1.evil.example",
            "localhost.evil.example",
            "10.0.0.1:80",
            "",
            "127.0.0.1:notaport",
            "[::1]:x",
        ] {
            assert!(!host_is_local(host), "host should be rejected: {host:?}");
        }
    }

    /// UT-PAP-002 (issue #2008): bound-port Host validation rejects wrong loopback ports.
    #[tokio::test]
    async fn ut_pap_002_host_port_pinning_rejects_mismatched_port() {
        // CONFORMANCE: REQ-PAP-002 / UT-PAP-002
        // COUNTEREXAMPLE: a bound instance accepts Host: 127.0.0.1:9999 or bare
        // Host: 127.0.0.1 when bound to port 7407, or accepts ::1 when bound != 80.
        use axum::{body::Body, middleware, routing::get, Router};
        use tower::ServiceExt;

        for host in [
            "127.0.0.1:7407",
            "localhost:7407",
            "LOCALHOST:7407",
            "[::1]:7407",
        ] {
            assert!(host_is_local_for_port(host, Some(7407)), "{host}");
        }
        for host in [
            "127.0.0.1:7408",
            "localhost:80",
            "[::1]:80",
            "127.0.0.1",
            "localhost",
            "[::1]",
            "::1",
            "evil.example:7407",
        ] {
            assert!(!host_is_local_for_port(host, Some(7407)), "{host}");
        }
        for host in ["127.0.0.1", "127.0.0.1:80", "localhost", "[::1]", "::1"] {
            assert!(host_is_local_for_port(host, Some(80)), "{host}");
        }
        assert!(!host_is_local_for_port("127.0.0.1:7407", Some(80)));

        let router =
            Router::new()
                .route("/", get(|| async { "ok" }))
                .layer(middleware::from_fn_with_state(
                    Some(7407u16),
                    require_local_host_for_port,
                ));
        let ok = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "127.0.0.1:7407")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let rejected = router
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "127.0.0.1:9999")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    }

    /// UT-PAP-003 (issue #2008): bound-port Origin validation rejects mismatched loopback ports.
    #[tokio::test]
    async fn ut_pap_003_origin_port_pinning_rejects_mismatched_port() {
        // CONFORMANCE: REQ-PAP-003 / UT-PAP-003
        // COUNTEREXAMPLE: a bound instance accepts Origin: http://127.0.0.1:61834
        // when bound to port 7407, letting another local service call endpoints.
        use axum::{body::Body, middleware, routing::get, Router};
        use tower::ServiceExt;

        assert!(origin_is_allowed_for_port(None, Some(7407)));
        for origin in [
            "http://127.0.0.1:7407",
            "http://localhost:7407",
            "http://[::1]:7407",
        ] {
            assert!(
                origin_is_allowed_for_port(Some(origin), Some(7407)),
                "{origin}"
            );
        }
        for origin in [
            "http://127.0.0.1:61834",
            "http://localhost:80",
            "http://[::1]:8080",
            "http://127.0.0.1",
            "null",
            "https://127.0.0.1:7407",
        ] {
            assert!(
                !origin_is_allowed_for_port(Some(origin), Some(7407)),
                "{origin}"
            );
        }

        let router =
            Router::new()
                .route("/", get(|| async { "ok" }))
                .layer(middleware::from_fn_with_state(
                    Some(7407u16),
                    require_local_origin_for_port,
                ));
        let ok = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::ORIGIN, "http://127.0.0.1:7407")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let rejected = router
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::ORIGIN, "http://127.0.0.1:61834")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    }

    /// UT-PAP-003 (traces to DET-PAP-003)
    #[test]
    fn ut_pap_003_origin_validation_accepts_absent_and_loopback() {
        assert!(origin_is_allowed(None), "absent Origin must pass");
        for origin in [
            "http://127.0.0.1:7407",
            "http://localhost:7407",
            "http://[::1]:7407",
        ] {
            assert!(
                origin_is_allowed(Some(origin)),
                "origin should be accepted: {origin}"
            );
        }
    }

    /// UT-PAP-004 (traces to DET-PAP-003)
    #[test]
    fn ut_pap_004_origin_validation_rejects_foreign_origins() {
        for origin in [
            "https://evil.example",
            "http://192.168.1.10:7407",
            "null",
            "file://",
            "http://localhost.evil.example",
            "http://",
            "https://127.0.0.1:7407",
        ] {
            assert!(
                !origin_is_allowed(Some(origin)),
                "origin should be rejected: {origin}"
            );
        }
    }

    /// UT-PAP-005 (traces to DET-PAP-004)
    #[test]
    fn ut_pap_005_token_verification_accepts_correct_token() {
        let token = SessionToken::generate();
        assert!(token.verify(token.as_str()), "own token must verify");
        assert_eq!(token.as_str().len(), 64, "token must be 64 hex chars");
        assert!(
            token.as_str().bytes().all(|b| b.is_ascii_hexdigit()),
            "token must be hex"
        );
        let other = SessionToken::generate();
        assert_ne!(
            token.as_str(),
            other.as_str(),
            "two generated tokens must differ"
        );
    }

    /// UT-PAP-006 (traces to DET-PAP-004)
    #[test]
    fn ut_pap_006_token_verification_rejects_wrong_tokens() {
        let token = SessionToken::generate();
        assert!(!token.verify(""), "empty token must be rejected");
        let truncated = &token.as_str()[..63];
        assert!(!token.verify(truncated), "truncated token must be rejected");
        let mut flipped = token.as_str().to_string();
        let last = flipped.pop().unwrap();
        flipped.push(if last == '0' { '1' } else { '0' });
        assert!(!token.verify(&flipped), "near-miss token must be rejected");
        let other = SessionToken::generate();
        assert!(
            !token.verify(other.as_str()),
            "different token must be rejected"
        );
    }

    /// UT-PAP-194: a ticket admits once, briefly, and teaches nothing when
    /// it fails.
    #[test]
    fn ut_pap_194_ticket_single_use_time_bounded_both_directions() {
        use std::time::{Duration, Instant};
        let tickets = DictationTickets::new();
        let now = Instant::now();

        // 1. 64 lowercase hex; two mints differ.
        let a = tickets.mint_at(now);
        let b = tickets.mint_at(now);
        assert_ne!(a, b);
        for ticket in [&a, &b] {
            assert_eq!(ticket.len(), 64);
            assert!(ticket
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
        }

        // 2. Consumed on first use.
        assert!(tickets.consume_at(&a, now + Duration::from_secs(1)));
        assert!(!tickets.consume_at(&a, now + Duration::from_secs(1)));

        // 3. Expiry refuses AND consumes; the replay is then unknown.
        assert!(!tickets.consume_at(&b, now + Duration::from_secs(11)));
        assert!(!tickets.consume_at(&b, now + Duration::from_secs(1)));

        // 4. Unknown and malformed shapes refuse without panic or growth.
        for hostile in ["", "zz", &"A".repeat(64), &"a".repeat(63), "../../x"] {
            assert!(!tickets.consume_at(hostile, now));
        }
        assert_eq!(tickets.pending_count(), 0);

        // 5. Minting prunes expired entries: only live intent is held.
        let c = tickets.mint_at(now);
        assert_eq!(tickets.pending_count(), 1);
        let _d = tickets.mint_at(now + Duration::from_secs(30));
        assert_eq!(tickets.pending_count(), 1, "the expired ticket was pruned");
        assert!(!tickets.consume_at(&c, now + Duration::from_secs(31)));
    }
}
