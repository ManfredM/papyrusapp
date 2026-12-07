//! Chat-scoped hidden website-browser coordination (REQ-PAP-272, DET-PAP-262).
//!
//! The Rust process never renders a website. It validates and correlates the
//! request, waits for the trusted native host, validates the returned PNG, and
//! hands the bytes to the selected model as an ordinary native image input.

use crate::library_fs as fs;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::store::valid_id;

pub const PROTOCOL_VERSION: u32 = 1;
pub const VIEWPORT_WIDTH: u32 = 1280;
pub const VIEWPORT_HEIGHT: u32 = 900;
pub const MAX_CAPTURE_BYTES: usize = 4 * 1024 * 1024;
pub const REQUEST_TIMEOUT_SECS: u64 = 25;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WebsiteConsentDecision {
    Deny,
    Chat,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WebsiteConsentPrompt {
    pub request_id: String,
    pub model_id: String,
    pub model_label: String,
    pub destination: String,
    pub provider: String,
    pub local: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
struct ApprovalKey {
    destination: String,
    capability_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ChatApproval {
    destination: String,
    capability_fingerprint: String,
}

struct PendingConsent {
    document_id: String,
    turn_id: String,
    key: ApprovalKey,
    sender: oneshot::Sender<WebsiteConsentDecision>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WebsiteAction {
    Open { url: String },
    Inspect { position: WebsitePosition },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum WebsitePosition {
    Named(String),
    Fraction(f64),
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WebsiteBrowserRequest {
    pub request_id: String,
    pub protocol_version: u32,
    pub document_id: String,
    pub action: WebsiteAction,
    pub viewport_width: u32,
    pub viewport_height: u32,
}

struct PendingRequest {
    document_id: String,
    turn_id: String,
    action: WebsiteAction,
    sender: oneshot::Sender<Result<WebsiteCapture, WebsiteBrowserError>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WebsiteCaptureMetadata {
    pub capture_id: String,
    pub final_url: String,
    pub title: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub document_height: u32,
    pub scroll_y: u32,
    pub size: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebsiteCapture {
    pub metadata: WebsiteCaptureMetadata,
    pub bytes: Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
struct StoredCapture {
    document_id: String,
    turn_id: String,
    capture: WebsiteCapture,
}

#[derive(Debug, Default)]
struct TurnState {
    opened: bool,
}

#[derive(Debug)]
pub enum WebsiteBrowserError {
    InvalidDocument,
    DocumentNotFound,
    ConsentNotFound,
    RequestNotFound,
    Refused(String),
    InvalidResult(String),
    Io(std::io::Error),
    Corrupt(String),
}

impl std::fmt::Display for WebsiteBrowserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDocument => f.write_str("invalid document id"),
            Self::DocumentNotFound => f.write_str("document not found"),
            Self::ConsentNotFound => {
                f.write_str("website-browser consent request is no longer pending")
            }
            Self::RequestNotFound => f.write_str("website-browser request is no longer pending"),
            Self::Refused(message) | Self::InvalidResult(message) | Self::Corrupt(message) => {
                f.write_str(message)
            }
            Self::Io(error) => write!(f, "website-browser storage error: {error}"),
        }
    }
}

impl std::error::Error for WebsiteBrowserError {}

impl From<std::io::Error> for WebsiteBrowserError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub struct WebsiteBrowserStore {
    documents_root: PathBuf,
    mutation: Mutex<()>,
    pending_consents: Mutex<HashMap<String, PendingConsent>>,
    pending_requests: Mutex<HashMap<String, PendingRequest>>,
    turns: Mutex<HashMap<String, TurnState>>,
    captures: Mutex<HashMap<String, StoredCapture>>,
    registered_hosts: Mutex<HashSet<String>>,
}

impl WebsiteBrowserStore {
    pub fn new(documents_root: PathBuf) -> Self {
        Self {
            documents_root,
            mutation: Mutex::new(()),
            pending_consents: Mutex::new(HashMap::new()),
            pending_requests: Mutex::new(HashMap::new()),
            turns: Mutex::new(HashMap::new()),
            captures: Mutex::new(HashMap::new()),
            registered_hosts: Mutex::new(HashSet::new()),
        }
    }

    pub fn register_host(
        &self,
        host_id: &str,
        protocol_version: u32,
    ) -> Result<(), WebsiteBrowserError> {
        if protocol_version != PROTOCOL_VERSION
            || host_id.len() < 24
            || host_id.len() > 128
            || !host_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(WebsiteBrowserError::Refused(
                "native website-browser handshake is invalid".into(),
            ));
        }
        self.registered_hosts
            .lock()
            .expect("website host lock poisoned")
            .insert(host_id.to_string());
        Ok(())
    }

    pub fn host_registered(&self, host_id: &str) -> bool {
        self.registered_hosts
            .lock()
            .expect("website host lock poisoned")
            .contains(host_id)
    }

    fn document_dir(&self, document_id: &str) -> Result<PathBuf, WebsiteBrowserError> {
        if !valid_id(document_id) {
            return Err(WebsiteBrowserError::InvalidDocument);
        }
        crate::local_sources::content_source_dir(&self.documents_root, document_id)
            .ok_or(WebsiteBrowserError::DocumentNotFound)
    }

    fn approvals_path(&self, document_id: &str) -> Result<PathBuf, WebsiteBrowserError> {
        Ok(self
            .document_dir(document_id)?
            .join("website-browser-consents.json"))
    }

    fn key(destination: &str, capability_fingerprint: &str) -> ApprovalKey {
        ApprovalKey {
            destination: destination.to_string(),
            capability_fingerprint: capability_fingerprint.to_string(),
        }
    }

    fn read_approvals(&self, document_id: &str) -> Result<Vec<ChatApproval>, WebsiteBrowserError> {
        let path = self.approvals_path(document_id)?;
        if !path.exists() {
            return Ok(Vec::new());
        }
        serde_json::from_slice(&fs::read(&path)?).map_err(|error| {
            WebsiteBrowserError::Corrupt(format!("corrupt {}: {error}", path.display()))
        })
    }

    fn write_approvals(
        &self,
        document_id: &str,
        approvals: &[ChatApproval],
    ) -> Result<(), WebsiteBrowserError> {
        let path = self.approvals_path(document_id)?;
        let bytes = serde_json::to_vec_pretty(approvals).map_err(|error| {
            WebsiteBrowserError::Corrupt(format!("cannot serialize browser consent: {error}"))
        })?;
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, bytes)?;
        fs::rename(temporary, path)?;
        Ok(())
    }

    pub fn preapproved(
        &self,
        document_id: &str,
        destination: &str,
        capability_fingerprint: &str,
    ) -> Result<bool, WebsiteBrowserError> {
        let key = Self::key(destination, capability_fingerprint);
        Ok(self.read_approvals(document_id)?.iter().any(|approval| {
            approval.destination == key.destination
                && approval.capability_fingerprint == key.capability_fingerprint
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_consent(
        &self,
        document_id: &str,
        turn_id: &str,
        destination: &str,
        capability_fingerprint: &str,
        model_id: &str,
        model_label: &str,
        provider: &str,
        local: bool,
    ) -> Result<
        (
            WebsiteConsentPrompt,
            oneshot::Receiver<WebsiteConsentDecision>,
        ),
        WebsiteBrowserError,
    > {
        self.document_dir(document_id)?;
        let request_id = random_id();
        let (sender, receiver) = oneshot::channel();
        self.pending_consents
            .lock()
            .expect("website consent lock poisoned")
            .insert(
                request_id.clone(),
                PendingConsent {
                    document_id: document_id.to_string(),
                    turn_id: turn_id.to_string(),
                    key: Self::key(destination, capability_fingerprint),
                    sender,
                },
            );
        Ok((
            WebsiteConsentPrompt {
                request_id,
                model_id: model_id.to_string(),
                model_label: model_label.to_string(),
                destination: destination.to_string(),
                provider: provider.to_string(),
                local,
            },
            receiver,
        ))
    }

    pub fn decide_consent(
        &self,
        document_id: &str,
        request_id: &str,
        decision: WebsiteConsentDecision,
    ) -> Result<(), WebsiteBrowserError> {
        let pending = {
            let mut values = self
                .pending_consents
                .lock()
                .expect("website consent lock poisoned");
            if values
                .get(request_id)
                .is_none_or(|pending| pending.document_id != document_id)
            {
                return Err(WebsiteBrowserError::ConsentNotFound);
            }
            values
                .remove(request_id)
                .expect("pending consent checked above")
        };
        if decision == WebsiteConsentDecision::Chat {
            let _guard = self
                .mutation
                .lock()
                .expect("browser consent mutation poisoned");
            let mut approvals = self.read_approvals(document_id)?;
            if !approvals.iter().any(|approval| {
                approval.destination == pending.key.destination
                    && approval.capability_fingerprint == pending.key.capability_fingerprint
            }) {
                approvals.push(ChatApproval {
                    destination: pending.key.destination.clone(),
                    capability_fingerprint: pending.key.capability_fingerprint.clone(),
                });
                self.write_approvals(document_id, &approvals)?;
            }
        }
        pending
            .sender
            .send(decision)
            .map_err(|_| WebsiteBrowserError::ConsentNotFound)
    }

    pub fn begin_request(
        &self,
        document_id: &str,
        turn_id: &str,
        action: WebsiteAction,
    ) -> Result<
        (
            WebsiteBrowserRequest,
            oneshot::Receiver<Result<WebsiteCapture, WebsiteBrowserError>>,
        ),
        WebsiteBrowserError,
    > {
        self.document_dir(document_id)?;
        if matches!(action, WebsiteAction::Inspect { .. })
            && !self
                .turns
                .lock()
                .expect("website turns lock poisoned")
                .get(turn_id)
                .is_some_and(|state| state.opened)
        {
            return Err(WebsiteBrowserError::Refused(
                "open_website must succeed before inspect_website in this turn".into(),
            ));
        }
        let request_id = random_id();
        let (sender, receiver) = oneshot::channel();
        self.pending_requests
            .lock()
            .expect("website request lock poisoned")
            .insert(
                request_id.clone(),
                PendingRequest {
                    document_id: document_id.to_string(),
                    turn_id: turn_id.to_string(),
                    action: action.clone(),
                    sender,
                },
            );
        Ok((
            WebsiteBrowserRequest {
                request_id,
                protocol_version: PROTOCOL_VERSION,
                document_id: document_id.to_string(),
                action,
                viewport_width: VIEWPORT_WIDTH,
                viewport_height: VIEWPORT_HEIGHT,
            },
            receiver,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        &self,
        document_id: &str,
        request_id: &str,
        final_url: String,
        title: String,
        viewport_width: u32,
        viewport_height: u32,
        document_height: u32,
        scroll_y: u32,
        bytes: Vec<u8>,
    ) -> Result<WebsiteCapture, WebsiteBrowserError> {
        let pending = {
            let mut values = self
                .pending_requests
                .lock()
                .expect("website request lock poisoned");
            if values
                .get(request_id)
                .is_none_or(|pending| pending.document_id != document_id)
            {
                return Err(WebsiteBrowserError::RequestNotFound);
            }
            values.remove(request_id).expect("pending request checked")
        };
        let result = validate_capture(
            final_url,
            title,
            viewport_width,
            viewport_height,
            document_height,
            scroll_y,
            bytes,
        )
        .map(|mut capture| {
            let mut turns = self.turns.lock().expect("website turns lock poisoned");
            let state = turns.entry(pending.turn_id.clone()).or_default();
            if matches!(pending.action, WebsiteAction::Open { .. }) {
                state.opened = true;
            }
            let capture_id = random_id();
            capture.metadata.capture_id = capture_id.clone();
            self.captures
                .lock()
                .expect("website captures lock poisoned")
                .insert(
                    capture_id,
                    StoredCapture {
                        document_id: document_id.to_string(),
                        turn_id: pending.turn_id.clone(),
                        capture: capture.clone(),
                    },
                );
            capture
        });
        let send_value = match &result {
            Ok(capture) => Ok(capture.clone()),
            Err(error) => Err(WebsiteBrowserError::InvalidResult(error.to_string())),
        };
        let _ = pending.sender.send(send_value);
        result
    }

    pub fn fail(
        &self,
        document_id: &str,
        request_id: &str,
        message: String,
    ) -> Result<(), WebsiteBrowserError> {
        let pending = {
            let mut values = self
                .pending_requests
                .lock()
                .expect("website request lock poisoned");
            if values
                .get(request_id)
                .is_none_or(|pending| pending.document_id != document_id)
            {
                return Err(WebsiteBrowserError::RequestNotFound);
            }
            values.remove(request_id).expect("pending request checked")
        };
        pending
            .sender
            .send(Err(WebsiteBrowserError::Refused(message)))
            .map_err(|_| WebsiteBrowserError::RequestNotFound)
    }

    pub fn capture(&self, document_id: &str, capture_id: &str) -> Option<WebsiteCapture> {
        self.captures
            .lock()
            .expect("website captures lock poisoned")
            .get(capture_id)
            .filter(|stored| stored.document_id == document_id)
            .map(|stored| stored.capture.clone())
    }

    /// REQ-PAP-272 / DET-PAP-262: the capture-to-insertion handover is a
    /// live-turn capability, not an attached-file lookup. Both scopes must
    /// match before `insert_image` may reuse the PNG bytes.
    pub fn capture_for_turn(
        &self,
        document_id: &str,
        turn_id: &str,
        capture_id: &str,
    ) -> Option<WebsiteCapture> {
        self.captures
            .lock()
            .expect("website captures lock poisoned")
            .get(capture_id)
            .filter(|stored| stored.document_id == document_id && stored.turn_id == turn_id)
            .map(|stored| stored.capture.clone())
    }

    pub fn revoke_document(&self, document_id: &str) -> Result<(), WebsiteBrowserError> {
        let _guard = self
            .mutation
            .lock()
            .expect("browser consent mutation poisoned");
        match self.write_approvals(document_id, &[]) {
            Ok(()) => {}
            // The package is already gone, so its consent file left with it.
            // A repeated delete must still clear the in-memory grants.
            Err(WebsiteBrowserError::DocumentNotFound) => {}
            Err(error) => return Err(error),
        }
        self.pending_consents
            .lock()
            .expect("website consent lock poisoned")
            .retain(|_, pending| pending.document_id != document_id);
        self.pending_requests
            .lock()
            .expect("website request lock poisoned")
            .retain(|_, pending| pending.document_id != document_id);
        self.captures
            .lock()
            .expect("website captures lock poisoned")
            .retain(|_, capture| capture.document_id != document_id);
        Ok(())
    }

    pub fn finish_turn(&self, turn_id: &str) {
        self.pending_consents
            .lock()
            .expect("website consent lock poisoned")
            .retain(|_, pending| pending.turn_id != turn_id);
        self.pending_requests
            .lock()
            .expect("website request lock poisoned")
            .retain(|_, pending| pending.turn_id != turn_id);
        self.captures
            .lock()
            .expect("website captures lock poisoned")
            .retain(|_, capture| capture.turn_id != turn_id);
        self.turns
            .lock()
            .expect("website turns lock poisoned")
            .remove(turn_id);
    }

    #[cfg(test)]
    fn counts(&self) -> (usize, usize, usize, usize) {
        (
            self.pending_consents.lock().unwrap().len(),
            self.pending_requests.lock().unwrap().len(),
            self.turns.lock().unwrap().len(),
            self.captures.lock().unwrap().len(),
        )
    }
}

pub fn parse_public_url(raw: &str) -> Result<Url, WebsiteBrowserError> {
    let mut url = Url::parse(raw)
        .map_err(|_| WebsiteBrowserError::Refused("website URL is invalid".into()))?;
    if url.scheme() != "https" {
        return Err(WebsiteBrowserError::Refused(
            "website URL must use HTTPS".into(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(WebsiteBrowserError::Refused(
            "website URL must not contain credentials".into(),
        ));
    }
    if url.port().is_some_and(|port| port != 443) || url.host_str().is_none() {
        return Err(WebsiteBrowserError::Refused(
            "website URL must use a public host and standard HTTPS port".into(),
        ));
    }
    url.set_fragment(None);
    if let Some(host) = url
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
    {
        if !is_global_address(host) {
            return Err(WebsiteBrowserError::Refused(
                "website host is not a public Internet address".into(),
            ));
        }
    }
    Ok(url)
}

pub async fn resolve_public_url(raw: &str) -> Result<String, WebsiteBrowserError> {
    let url = parse_public_url(raw)?;
    let host = url.host_str().expect("validated host");
    let addresses: HashSet<IpAddr> = tokio::net::lookup_host((host, 443))
        .await
        .map_err(|_| WebsiteBrowserError::Refused("website host could not be resolved".into()))?
        .map(|address| address.ip())
        .collect();
    validate_resolved_addresses(&addresses)?;
    Ok(url.to_string())
}

pub fn validate_resolved_addresses(addresses: &HashSet<IpAddr>) -> Result<(), WebsiteBrowserError> {
    if addresses.is_empty() || addresses.iter().any(|address| !is_global_address(*address)) {
        return Err(WebsiteBrowserError::Refused(
            "website host is not a public Internet address".into(),
        ));
    }
    Ok(())
}

pub fn is_global_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => global_v4(address),
        IpAddr::V6(address) => {
            if let Some(mapped) = address.to_ipv4_mapped() {
                return global_v4(mapped);
            }
            let [a, b, c, d, e, f, ..] = address.segments();
            !(address.is_unspecified()
                || address.is_loopback()
                || address.is_multicast()
                // ::/96 (deprecated IPv4-compatible)
                || [a, b, c, d, e, f] == [0, 0, 0, 0, 0, 0]
                // ::ffff:0:0:0/96 (IPv4-translated SIIT)
                || [a, b, c, d, e, f] == [0, 0, 0, 0, 0xffff, 0]
                // 64:ff9b::/96 (NAT64 well-known)
                || [a, b, c, d, e, f] == [0x0064, 0xff9b, 0, 0, 0, 0]
                // 64:ff9b:1::/48 (NAT64 local-use)
                || (a == 0x0064 && b == 0xff9b && c == 0x0001)
                // 100::/64 (discard-only)
                || (a == 0x0100 && b == 0 && c == 0 && d == 0)
                // 2001::/32 (Teredo)
                || (a == 0x2001 && b == 0x0000)
                // 2001:2::/48 (benchmarking)
                || (a == 0x2001 && b == 0x0002 && c == 0x0000)
                // 2001:db8::/32 (documentation)
                || (a == 0x2001 && b == 0x0db8)
                // 2002::/16 (6to4)
                || a == 0x2002
                // fc00::/7 (unique local)
                || (a & 0xfe00) == 0xfc00
                // fe80::/10 (link-local)
                || (a & 0xffc0) == 0xfe80
                // fec0::/10 (deprecated site-local)
                || (a & 0xffc0) == 0xfec0)
        }
    }
}

fn global_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

pub fn parse_position(value: &serde_json::Value) -> Result<WebsitePosition, String> {
    match value {
        serde_json::Value::String(value) if matches!(value.as_str(), "start" | "end") => {
            Ok(WebsitePosition::Named(value.clone()))
        }
        serde_json::Value::Number(value) => value
            .as_f64()
            .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
            .map(WebsitePosition::Fraction)
            .ok_or_else(|| "position must be start, end, or a finite number from 0 to 1".into()),
        _ => Err("position must be start, end, or a finite number from 0 to 1".into()),
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_capture(
    final_url: String,
    title: String,
    viewport_width: u32,
    viewport_height: u32,
    document_height: u32,
    scroll_y: u32,
    bytes: Vec<u8>,
) -> Result<WebsiteCapture, WebsiteBrowserError> {
    parse_public_url(&final_url)?;
    if title.chars().count() > 512 {
        return Err(WebsiteBrowserError::InvalidResult(
            "website title is too long".into(),
        ));
    }
    if bytes.len() > MAX_CAPTURE_BYTES {
        return Err(WebsiteBrowserError::InvalidResult(
            "website capture is larger than 4 MiB".into(),
        ));
    }
    let (png_width, png_height) = png_dimensions(&bytes)?;
    if viewport_width == 0
        || viewport_height == 0
        || viewport_width > VIEWPORT_WIDTH
        || viewport_height > VIEWPORT_HEIGHT
        || png_width != viewport_width
        || png_height != viewport_height
        || document_height < viewport_height
        || scroll_y > document_height.saturating_sub(viewport_height)
    {
        return Err(WebsiteBrowserError::InvalidResult(
            "website capture geometry is invalid".into(),
        ));
    }
    let size = bytes.len();
    Ok(WebsiteCapture {
        metadata: WebsiteCaptureMetadata {
            capture_id: String::new(),
            final_url,
            title,
            viewport_width,
            viewport_height,
            document_height,
            scroll_y,
            size,
        },
        bytes: Arc::new(bytes),
    })
}

pub fn png_dimensions(bytes: &[u8]) -> Result<(u32, u32), WebsiteBrowserError> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return Err(WebsiteBrowserError::InvalidResult(
            "website capture is not a valid PNG".into(),
        ));
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().expect("four bytes"));
    let height = u32::from_be_bytes(bytes[20..24].try_into().expect("four bytes"));
    if width == 0 || height == 0 {
        return Err(WebsiteBrowserError::InvalidResult(
            "website capture has empty dimensions".into(),
        ));
    }
    Ok((width, height))
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes
    }

    fn png_sized(width: u32, height: u32, size: usize) -> Vec<u8> {
        let mut bytes = png(width, height);
        bytes.resize(size, 0);
        bytes
    }

    fn store() -> (tempfile::TempDir, WebsiteBrowserStore, String) {
        let temp = tempfile::tempdir().unwrap();
        let document_id = "browser-policy".to_string();
        let document_dir = temp.path().join(&document_id);
        let store_root = temp.path().to_path_buf();
        fs::create_dir(&document_dir).unwrap();
        fs::write(document_dir.join("meta.json"), "{}").unwrap();
        (temp, WebsiteBrowserStore::new(store_root), document_id)
    }

    #[tokio::test]
    async fn ut_pap_428_hidden_website_browser_policy_and_state_machine() {
        // CONFORMANCE: REQ-PAP-272 / UT-PAP-428
        // COUNTEREXAMPLE: a private destination, reused consent from another
        // model, stale result, malformed PNG, or post-turn capture is accepted.
        for invalid in [
            "http://example.com",
            "https://user:secret@example.com",
            "https://127.0.0.1/",
            "https://[::1]/",
            "file:///etc/passwd",
        ] {
            assert!(parse_public_url(invalid).is_err(), "accepted {invalid}");
        }
        assert_eq!(
            parse_public_url("https://example.com/page#fragment")
                .unwrap()
                .as_str(),
            "https://example.com/page"
        );
        // CONFORMANCE: REQ-PAP-248 / UT-PAP-428
        // COUNTEREXAMPLE: NAT64, IPv4-compatible, IPv4-translated, discard,
        // Teredo, benchmarking, 6to4, deprecated site-local, or mapped
        // link-local addresses are classified as public Internet targets.
        for private in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "192.168.0.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:0:127.0.0.1",
            "64:ff9b::127.0.0.1",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:2::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "fc00::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
        ] {
            assert!(
                !is_global_address(private.parse().unwrap()),
                "accepted {private}"
            );
        }
        assert!(is_global_address("93.184.216.34".parse().unwrap()));
        assert!(is_global_address(
            "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
        ));
        let mixed = HashSet::from([
            "93.184.216.34".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
        ]);
        assert!(validate_resolved_addresses(&mixed).is_err());
        assert!(validate_resolved_addresses(&HashSet::new()).is_err());

        assert_eq!(
            parse_position(&serde_json::json!("start")).unwrap(),
            WebsitePosition::Named("start".into())
        );
        assert_eq!(
            parse_position(&serde_json::json!("end")).unwrap(),
            WebsitePosition::Named("end".into())
        );
        assert_eq!(
            parse_position(&serde_json::json!(0.375)).unwrap(),
            WebsitePosition::Fraction(0.375)
        );
        for invalid in [
            serde_json::json!(null),
            serde_json::json!("middle"),
            serde_json::json!(-0.1),
            serde_json::json!(1.1),
        ] {
            assert!(parse_position(&invalid).is_err());
        }

        let (_temp, store, document_id) = store();
        assert!(store.register_host("short", PROTOCOL_VERSION).is_err());
        assert!(store
            .register_host("native-host-0123456789-abcdef", PROTOCOL_VERSION + 1)
            .is_err());
        store
            .register_host("native-host-0123456789-abcdef", PROTOCOL_VERSION)
            .unwrap();
        assert!(store.host_registered("native-host-0123456789-abcdef"));
        assert!(!store
            .preapproved(&document_id, "model-a", "png-v1")
            .unwrap());
        let (denied_prompt, denied) = store
            .begin_consent(
                &document_id,
                "turn-denied",
                "model-a",
                "png-v1",
                "id-a",
                "Model A",
                "openai",
                false,
            )
            .unwrap();
        store
            .decide_consent(
                &document_id,
                &denied_prompt.request_id,
                WebsiteConsentDecision::Deny,
            )
            .unwrap();
        assert_eq!(denied.await.unwrap(), WebsiteConsentDecision::Deny);
        assert!(!store
            .preapproved(&document_id, "model-a", "png-v1")
            .unwrap());
        let (prompt, consent) = store
            .begin_consent(
                &document_id,
                "turn-a",
                "model-a",
                "png-v1",
                "id-a",
                "Model A",
                "openai",
                false,
            )
            .unwrap();
        assert_eq!(prompt.model_id, "id-a");
        assert_eq!(prompt.model_label, "Model A");
        assert_eq!(prompt.destination, "model-a");
        assert_eq!(prompt.provider, "openai");
        assert!(!prompt.local);
        store
            .decide_consent(
                &document_id,
                &prompt.request_id,
                WebsiteConsentDecision::Chat,
            )
            .unwrap();
        assert_eq!(consent.await.unwrap(), WebsiteConsentDecision::Chat);
        assert!(store
            .preapproved(&document_id, "model-a", "png-v1")
            .unwrap());
        assert!(!store
            .preapproved(&document_id, "model-b", "png-v1")
            .unwrap());
        assert!(!store
            .preapproved(&document_id, "model-a", "png-v2")
            .unwrap());

        assert!(store
            .begin_request(
                &document_id,
                "turn-a",
                WebsiteAction::Inspect {
                    position: WebsitePosition::Named("end".into())
                },
            )
            .is_err());
        let (request, result) = store
            .begin_request(
                &document_id,
                "turn-a",
                WebsiteAction::Open {
                    url: "https://example.com/".into(),
                },
            )
            .unwrap();
        assert_eq!(request.protocol_version, PROTOCOL_VERSION);
        assert_eq!(request.document_id, document_id);
        assert_eq!(request.viewport_width, VIEWPORT_WIDTH);
        assert_eq!(request.viewport_height, VIEWPORT_HEIGHT);
        assert_eq!(
            request.action,
            WebsiteAction::Open {
                url: "https://example.com/".into()
            }
        );
        let capture = store
            .resolve(
                &document_id,
                &request.request_id,
                "https://example.com/final".into(),
                "Distinctive title".into(),
                2,
                3,
                30,
                7,
                png(2, 3),
            )
            .unwrap();
        assert_eq!(result.await.unwrap().unwrap(), capture);
        assert!(!capture.metadata.capture_id.is_empty());
        assert_eq!(capture.metadata.final_url, "https://example.com/final");
        assert_eq!(capture.metadata.title, "Distinctive title");
        assert_eq!(capture.metadata.viewport_width, 2);
        assert_eq!(capture.metadata.viewport_height, 3);
        assert_eq!(capture.metadata.document_height, 30);
        assert_eq!(capture.metadata.scroll_y, 7);
        assert_eq!(capture.metadata.size, 24);
        assert_eq!(capture.bytes.as_slice(), png(2, 3));
        assert!(store
            .resolve(
                &document_id,
                &request.request_id,
                "https://example.com".into(),
                String::new(),
                2,
                3,
                3,
                0,
                png(2, 3)
            )
            .is_err());
        assert!(store
            .capture(&document_id, &capture.metadata.capture_id)
            .is_some());
        assert_eq!(
            store
                .capture_for_turn(&document_id, "turn-a", &capture.metadata.capture_id)
                .unwrap(),
            capture
        );
        assert!(store
            .capture_for_turn(&document_id, "turn-wrong", &capture.metadata.capture_id)
            .is_none());

        let document_two = "browser-policy-two";
        fs::create_dir(_temp.path().join(document_two)).unwrap();
        fs::write(_temp.path().join(document_two).join("meta.json"), "{}").unwrap();
        assert!(!store
            .preapproved(document_two, "model-a", "png-v1")
            .unwrap());
        assert!(store
            .capture_for_turn(document_two, "turn-a", &capture.metadata.capture_id)
            .is_none());

        let (cross_request, cross_result) = store
            .begin_request(
                &document_id,
                "turn-cross",
                WebsiteAction::Open {
                    url: "https://example.com/".into(),
                },
            )
            .unwrap();
        assert!(store
            .resolve(
                document_two,
                &cross_request.request_id,
                "https://example.com/".into(),
                String::new(),
                2,
                3,
                3,
                0,
                png(2, 3)
            )
            .is_err());
        store
            .resolve(
                &document_id,
                &cross_request.request_id,
                "https://example.com/".into(),
                String::new(),
                2,
                3,
                3,
                0,
                png(2, 3),
            )
            .unwrap();
        assert!(cross_result.await.unwrap().is_ok());

        let (inspect, _) = store
            .begin_request(
                &document_id,
                "turn-a",
                WebsiteAction::Inspect {
                    position: WebsitePosition::Fraction(0.5),
                },
            )
            .unwrap();
        assert_eq!(
            inspect.action,
            WebsiteAction::Inspect {
                position: WebsitePosition::Fraction(0.5)
            }
        );
        assert!(store
            .resolve(
                &document_id,
                &inspect.request_id,
                "https://127.0.0.1".into(),
                "private".into(),
                2,
                3,
                3,
                0,
                png(2, 3)
            )
            .is_err());
        assert!(png_dimensions(b"not a png").is_err());
        assert!(validate_capture(
            "https://example.com/".into(),
            "x".repeat(513),
            2,
            3,
            3,
            0,
            png(2, 3)
        )
        .is_err());
        assert!(validate_capture(
            "https://example.com/".into(),
            String::new(),
            2,
            3,
            3,
            0,
            png_sized(2, 3, MAX_CAPTURE_BYTES)
        )
        .is_ok());
        assert!(validate_capture(
            "https://example.com/".into(),
            String::new(),
            2,
            3,
            3,
            0,
            png_sized(2, 3, MAX_CAPTURE_BYTES + 1)
        )
        .is_err());
        for invalid_geometry in [
            (0, 3, 3, 0),
            (VIEWPORT_WIDTH + 1, 3, 3, 0),
            (2, VIEWPORT_HEIGHT + 1, VIEWPORT_HEIGHT + 1, 0),
            (2, 3, 2, 0),
            (2, 3, 30, 28),
        ] {
            assert!(validate_capture(
                "https://example.com/".into(),
                String::new(),
                invalid_geometry.0,
                invalid_geometry.1,
                invalid_geometry.2,
                invalid_geometry.3,
                png(invalid_geometry.0.max(1), invalid_geometry.1.max(1)),
            )
            .is_err());
        }

        // CONFORMANCE: REQ-PAP-272 / UT-PAP-428
        // COUNTEREXAMPLE: Papyrus refuses capture 13 or any later capture because the
        // turn crossed the former 12-capture or 48 MiB aggregate browser quota.
        const REPEATED_CAPTURES: usize = 24;
        let repeated_turn = "turn-repeated-captures";
        for capture_index in 0..REPEATED_CAPTURES {
            let (capture_request, capture_result) = store
                .begin_request(
                    &document_id,
                    repeated_turn,
                    WebsiteAction::Open {
                        url: format!("https://example.com/{capture_index}"),
                    },
                )
                .unwrap();
            let repeated_capture = store
                .resolve(
                    &document_id,
                    &capture_request.request_id,
                    format!("https://example.com/{capture_index}"),
                    format!("Capture {capture_index}"),
                    2,
                    3,
                    3,
                    0,
                    png_sized(2, 3, MAX_CAPTURE_BYTES),
                )
                .unwrap();
            assert_eq!(
                repeated_capture.metadata.size, MAX_CAPTURE_BYTES,
                "capture {capture_index} did not reach the per-capture byte boundary"
            );
            assert!(capture_result.await.unwrap().is_ok());
        }

        let mac = include_str!("../packaging/macos/PapyrusWebsiteBrowser.swift");
        let windows = include_str!("../packaging/windows/PapyrusWebsiteBrowser.cs");
        let authoring = include_str!("../static/features/authoring.js");
        let library = include_str!("../static/features/library.js");
        let confirmation = include_str!("../design-system/dialogs/confirm-overlay.js");
        for source in [mac, windows] {
            assert!(source.contains("ProtocolVersion") || source.contains("protocolVersion"));
            assert!(!source.contains("NSWorkspace.shared.open"));
            assert!(!source.contains("ShellExecute"));
            assert!(!source.contains("Process.Start"));
        }
        assert!(mac.contains(".nonPersistent()"));
        assert!(mac.contains("PapyrusPublicHTTPSProxy"));
        assert!(mac.contains("proxyConfigurations"));
        assert!(mac.contains("^ws://"));
        assert!(mac.contains("^wss://"));
        assert!(mac.contains("window.orderOut(nil)"));
        assert!(mac.contains("window.isReleasedWhenClosed = false"));
        assert!(mac.contains("pixelsWide: 1280"));
        assert!(mac.contains("pixelsHigh: 900"));
        assert!(windows.contains("IsInPrivateModeEnabled = true"));
        assert!(windows.contains("PublicHttpsConnectProxy"));
        assert!(windows.contains("--proxy-server="));
        assert!(windows.contains("controller.IsVisible = false"));
        assert!(windows.contains("new StringContent(pendingRequestId!), \"request_id\""));
        assert!(authoring.contains("t('consent.deny')"));
        assert!(!authoring.contains("t('action.deny')"));
        assert!(authoring.contains("'primary',\n              false"));
        assert!(library.contains("showPermanentStatus"));
        assert!(confirmation.contains("model.showStatus !== false"));
        for (locale, catalog) in [
            ("de", include_str!("../static/locales/de.json")),
            ("en", include_str!("../static/locales/en.json")),
            ("es", include_str!("../static/locales/es.json")),
            ("fr", include_str!("../static/locales/fr.json")),
            ("ja", include_str!("../static/locales/ja.json")),
            ("ko", include_str!("../static/locales/ko.json")),
            ("pt-BR", include_str!("../static/locales/pt-BR.json")),
            ("ru", include_str!("../static/locales/ru.json")),
            ("zh-Hans", include_str!("../static/locales/zh-Hans.json")),
        ] {
            let catalog: serde_json::Value = serde_json::from_str(catalog).unwrap();
            for key in [
                "website.consentTitle",
                "website.consentDetail",
                "website.allowChat",
                "consent.deny",
            ] {
                assert!(
                    catalog[key]
                        .as_str()
                        .is_some_and(|value| !value.trim().is_empty()),
                    "{locale} is missing localized {key}"
                );
            }
        }

        store.finish_turn("turn-cross");
        store.finish_turn("turn-a");
        store.finish_turn(repeated_turn);
        assert_eq!(store.counts(), (0, 0, 0, 0));
        assert!(store
            .capture(&document_id, &capture.metadata.capture_id)
            .is_none());
        assert!(store
            .capture_for_turn(&document_id, "turn-a", &capture.metadata.capture_id)
            .is_none());
        store.revoke_document(&document_id).unwrap();
        assert!(!store
            .preapproved(&document_id, "model-a", "png-v1")
            .unwrap());
    }
}
