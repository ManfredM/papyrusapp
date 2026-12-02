//! Live rendered-document screenshot capture (SYS-PAP-241, DD-208, DET-PAP-453).
//!
//! Complements DOM-geometry inspection (`canvas_inspect`, DD-061) for
//! vision-capable models running inside the native Papyrus host. The server
//! validates arguments and element ids, coordinates a bounded pending request
//! over the open turn or helper event stream, validates the returned PNG bytes
//! and pixel dimensions, and routes delivery through `ModelUploadStore` so
//! hosted models require destination-bound user approval while local in-process
//! models receive the screenshot directly on-machine.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::canvas_inspect::Rect;

pub const PROTOCOL_VERSION: u32 = 1;
pub const SCREENSHOT_TIMEOUT_SECS: u64 = 25;
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SCREENSHOT_EDGE: u32 = 2048;

/// What the model asked `screenshot_document` to capture.
#[derive(Debug, Clone, PartialEq)]
pub enum ScreenshotAction {
    /// Capture whatever is currently visible in `#canvas`.
    Capture,
    /// Scroll a stable element id into view, then capture.
    ScrollToId { id: String },
    /// Scroll to a document-relative position (`start`, `end`, or finite fraction), then capture.
    ScrollToPosition { position: String },
}

/// Validated PNG screenshot and viewport metadata returned by the native host.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotCapture {
    pub width: u32,
    pub height: u32,
    pub bytes: Arc<Vec<u8>>,
    pub viewport: Rect,
    pub document_height: f64,
    pub clamped: bool,
    pub moved: bool,
}

/// Structured viewport metadata serialized as the text part of `ToolMessage::FileResult`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScreenshotMetadata {
    pub width: u32,
    pub height: u32,
    pub size: usize,
    pub viewport: Rect,
    pub document_height: f64,
    pub clamped: bool,
}

impl ScreenshotCapture {
    pub fn metadata(&self) -> ScreenshotMetadata {
        ScreenshotMetadata {
            width: self.width,
            height: self.height,
            size: self.bytes.len(),
            viewport: self.viewport,
            document_height: self.document_height,
            clamped: self.clamped,
        }
    }
}

/// Why a document screenshot could not be captured.
#[derive(Debug, Clone, PartialEq)]
pub enum ScreenshotError {
    /// No canvas is open, or it belongs to another document.
    CanvasUnavailable,
    /// The canvas is still painting or unpopulated.
    CanvasPainting,
    /// The native screenshot host is unavailable or not registered.
    HostUnavailable,
    /// The native host did not reply within [`SCREENSHOT_TIMEOUT_SECS`].
    TimedOut,
    /// The requested element id is not in the rendered document.
    UnknownId(String),
    /// The native host returned an invalid PNG or metadata payload.
    InvalidPayload(String),
    /// The turn ended or the request was superseded.
    Cancelled,
}

impl std::fmt::Display for ScreenshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CanvasUnavailable => write!(
                f,
                "the document canvas is not open, so a screenshot cannot be captured"
            ),
            Self::CanvasPainting => write!(
                f,
                "the document canvas is still painting; ask again after the edit settles"
            ),
            Self::HostUnavailable => write!(
                f,
                "live document screenshot capture is unavailable in this host"
            ),
            Self::TimedOut => write!(
                f,
                "the document canvas did not return a screenshot within {SCREENSHOT_TIMEOUT_SECS}s"
            ),
            Self::UnknownId(id) => write!(
                f,
                "no rendered element has id '{id}' — call get_outline for current ids"
            ),
            Self::InvalidPayload(reason) => write!(f, "invalid document screenshot: {reason}"),
            Self::Cancelled => {
                write!(f, "the screenshot capture was cancelled before completing")
            }
        }
    }
}

pub type ScreenshotOutcome = Result<ScreenshotCapture, ScreenshotError>;

/// DET-PAP-453: validate `screenshot_document` arguments, treating JSON `null`
/// identically to omission for OpenAI strict-schema projection.
pub fn parse_screenshot_request(args: &serde_json::Value) -> Result<ScreenshotAction, String> {
    let obj = match args {
        serde_json::Value::Null => None,
        serde_json::Value::Object(map) => Some(map),
        _ => return Err("arguments must be a JSON object".into()),
    };
    let id = obj.and_then(|map| map.get("id")).filter(|v| !v.is_null());
    let pos = obj
        .and_then(|map| map.get("position"))
        .filter(|v| !v.is_null());
    match (id, pos) {
        (Some(_), Some(_)) => Err("pass at most one of 'id' or 'position', not both".into()),
        (None, None) => Ok(ScreenshotAction::Capture),
        (Some(value), None) => {
            let id = value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "'id' must be a non-empty string".to_string())?;
            Ok(ScreenshotAction::ScrollToId { id: id.to_string() })
        }
        (None, Some(value)) => {
            if let Some(word) = value.as_str() {
                if matches!(word, "start" | "end") {
                    return Ok(ScreenshotAction::ScrollToPosition {
                        position: word.to_string(),
                    });
                }
                return Err("'position' string must be \"start\" or \"end\"".into());
            }
            if let Some(number) = value.as_f64().filter(|n| n.is_finite()) {
                // Out-of-range finite fractions pass through untouched so the
                // frame clamps in pixel space and reports `clamped: true`.
                return Ok(ScreenshotAction::ScrollToPosition {
                    position: number.to_string(),
                });
            }
            Err("'position' must be \"start\", \"end\", or a finite number".into())
        }
    }
}

/// DET-PAP-453: verify PNG signature, byte limit, decodability, and pixel bounds.
pub fn validate_screenshot_png(bytes: &[u8]) -> Result<(u32, u32), ScreenshotError> {
    if bytes.is_empty() {
        return Err(ScreenshotError::InvalidPayload(
            "empty image payload".into(),
        ));
    }
    if bytes.len() > MAX_SCREENSHOT_BYTES {
        return Err(ScreenshotError::InvalidPayload(format!(
            "image exceeds maximum size of {MAX_SCREENSHOT_BYTES} bytes"
        )));
    }
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return Err(ScreenshotError::InvalidPayload(
            "payload is not a valid PNG image".into(),
        ));
    }
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|err| ScreenshotError::InvalidPayload(format!("corrupt PNG: {err}")))?;
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 {
        return Err(ScreenshotError::InvalidPayload(
            "PNG dimensions must be positive".into(),
        ));
    }
    if width > MAX_SCREENSHOT_EDGE || height > MAX_SCREENSHOT_EDGE {
        return Err(ScreenshotError::InvalidPayload(format!(
            "PNG dimensions {width}x{height} exceed maximum edge {MAX_SCREENSHOT_EDGE}"
        )));
    }
    Ok((width, height))
}

/// Validate finite viewport coordinates and document height.
pub fn validate_viewport(viewport: &Rect, document_height: f64) -> Result<(), ScreenshotError> {
    if !viewport.x.is_finite()
        || !viewport.y.is_finite()
        || !viewport.width.is_finite()
        || !viewport.height.is_finite()
        || viewport.width < 0.0
        || viewport.height < 0.0
        || !document_height.is_finite()
        || document_height < 0.0
    {
        return Err(ScreenshotError::InvalidPayload(
            "viewport coordinates and document_height must be finite".into(),
        ));
    }
    Ok(())
}

/// Mint a random request identifier for correlating a pending screenshot.
pub fn new_request_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct PendingScreenshot {
    document_id: String,
    turn_id: String,
    sender: oneshot::Sender<ScreenshotOutcome>,
}

/// Registry of native screenshot hosts and in-flight screenshot requests.
#[derive(Default)]
pub struct DocumentScreenshotStore {
    hosts: Mutex<HashSet<String>>,
    pending: Mutex<HashMap<String, PendingScreenshot>>,
}

impl DocumentScreenshotStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a native host capability handshake.
    pub fn register_host(&self, host_id: &str) -> Result<(), ScreenshotError> {
        let trimmed = host_id.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || !trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ScreenshotError::InvalidPayload(
                "invalid screenshot host id".into(),
            ));
        }
        self.hosts
            .lock()
            .expect("screenshot host lock poisoned")
            .insert(trimmed.to_string());
        Ok(())
    }

    /// Whether the given native host id has completed its handshake.
    pub fn host_registered(&self, host_id: &str) -> bool {
        self.hosts
            .lock()
            .expect("screenshot host lock poisoned")
            .contains(host_id)
    }

    /// Register a pending screenshot request and return the receiver awaited by the tool loop.
    pub fn begin(
        &self,
        document_id: &str,
        turn_id: &str,
        request_id: String,
    ) -> oneshot::Receiver<ScreenshotOutcome> {
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .expect("screenshot pending lock poisoned")
            .insert(
                request_id,
                PendingScreenshot {
                    document_id: document_id.to_string(),
                    turn_id: turn_id.to_string(),
                    sender,
                },
            );
        receiver
    }

    /// Resolve a pending screenshot from the authenticated response route.
    /// Rejects unknown ids or mismatched documents so a reply cannot cross turns.
    pub fn resolve(
        &self,
        document_id: &str,
        request_id: &str,
        outcome: ScreenshotOutcome,
    ) -> Result<(), ScreenshotError> {
        let mut pending = self
            .pending
            .lock()
            .expect("screenshot pending lock poisoned");
        if pending
            .get(request_id)
            .is_none_or(|entry| entry.document_id != document_id)
        {
            return Err(ScreenshotError::Cancelled);
        }
        if let Some(entry) = pending.remove(request_id) {
            let _ = entry.sender.send(outcome);
        }
        Ok(())
    }

    /// Cancel every pending request belonging to `turn_id` when the turn ends.
    pub fn finish_turn(&self, turn_id: &str) {
        let mut pending = self
            .pending
            .lock()
            .expect("screenshot pending lock poisoned");
        pending.retain(|_, entry| entry.turn_id != turn_id);
    }

    #[cfg(test)]
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .expect("screenshot pending lock poisoned")
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba([24, 92, 180, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn sample_viewport() -> Rect {
        Rect {
            x: 0.0,
            y: 120.0,
            width: 800.0,
            height: 600.0,
        }
    }

    // CONFORMANCE: REQ-PAP-438 / UT-PAP-1122
    // COUNTEREXAMPLE: OpenAI strict-schema JSON nulls are rejected, conflicting
    // selectors are accepted, or out-of-range positions are pre-clamped server-side.
    #[test]
    fn ut_pap_1122_parse_screenshot_arguments_and_strict_nulls() {
        assert_eq!(
            parse_screenshot_request(&json!({})),
            Ok(ScreenshotAction::Capture)
        );
        assert_eq!(
            parse_screenshot_request(&json!({ "id": null, "position": null })),
            Ok(ScreenshotAction::Capture)
        );
        assert_eq!(
            parse_screenshot_request(&json!({ "id": "p4", "position": null })),
            Ok(ScreenshotAction::ScrollToId { id: "p4".into() })
        );
        assert_eq!(
            parse_screenshot_request(&json!({ "id": null, "position": "start" })),
            Ok(ScreenshotAction::ScrollToPosition {
                position: "start".into()
            })
        );
        assert_eq!(
            parse_screenshot_request(&json!({ "position": "end" })),
            Ok(ScreenshotAction::ScrollToPosition {
                position: "end".into()
            })
        );
        // Out-of-range finite fractions pass through untouched for frame clamping.
        assert_eq!(
            parse_screenshot_request(&json!({ "position": 1.75 })),
            Ok(ScreenshotAction::ScrollToPosition {
                position: "1.75".into()
            })
        );
        assert_eq!(
            parse_screenshot_request(&json!({ "position": -0.25 })),
            Ok(ScreenshotAction::ScrollToPosition {
                position: "-0.25".into()
            })
        );
        assert!(parse_screenshot_request(&json!({ "id": "p4", "position": "end" })).is_err());
        assert!(parse_screenshot_request(&json!({ "id": "   " })).is_err());
        assert!(parse_screenshot_request(&json!({ "position": "middle" })).is_err());
        assert!(parse_screenshot_request(&json!({ "position": true })).is_err());
        assert!(parse_screenshot_request(&json!("bad")).is_err());
    }

    // CONFORMANCE: REQ-PAP-438 / UT-PAP-1122
    // COUNTEREXAMPLE: non-PNG bytes, corrupt PNGs, oversized payloads, or
    // oversized pixel edges pass validation and reach the model.
    #[test]
    fn ut_pap_1122_validate_png_bounds_and_viewport() {
        let valid = tiny_png(64, 48);
        assert_eq!(validate_screenshot_png(&valid), Ok((64, 48)));

        assert!(matches!(
            validate_screenshot_png(&[]),
            Err(ScreenshotError::InvalidPayload(_))
        ));
        assert!(matches!(
            validate_screenshot_png(b"not a png at all, just plain text bytes"),
            Err(ScreenshotError::InvalidPayload(_))
        ));
        let mut corrupt = valid.clone();
        corrupt.truncate(30);
        assert!(matches!(
            validate_screenshot_png(&corrupt),
            Err(ScreenshotError::InvalidPayload(_))
        ));
        let oversized_bytes = vec![0u8; MAX_SCREENSHOT_BYTES + 1];
        assert!(matches!(
            validate_screenshot_png(&oversized_bytes),
            Err(ScreenshotError::InvalidPayload(_))
        ));
        let oversized_edge = tiny_png(MAX_SCREENSHOT_EDGE + 1, 2);
        assert!(matches!(
            validate_screenshot_png(&oversized_edge),
            Err(ScreenshotError::InvalidPayload(_))
        ));

        assert!(validate_viewport(&sample_viewport(), 1800.0).is_ok());
        assert!(validate_viewport(
            &Rect {
                x: f64::NAN,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            500.0
        )
        .is_err());
        assert!(validate_viewport(&sample_viewport(), -1.0).is_err());
    }

    // CONFORMANCE: REQ-PAP-438 / UT-PAP-1122
    // COUNTEREXAMPLE: unregistered hosts are accepted, a reply resolves another
    // document's pending request, a duplicate reply succeeds, or finish_turn leaks.
    #[test]
    fn ut_pap_1122_store_host_gating_and_pending_lifecycle() {
        let store = DocumentScreenshotStore::new();
        assert!(!store.host_registered("host-1"));
        assert!(store.register_host("").is_err());
        assert!(store.register_host("bad host!").is_err());
        store.register_host("host-1").unwrap();
        assert!(store.host_registered("host-1"));

        let mut rx = store.begin("doc-a", "turn-1", "req-1".into());
        assert_eq!(store.pending_count(), 1);
        // Cross-document reply is rejected and keeps the pending entry intact.
        assert_eq!(
            store.resolve("doc-b", "req-1", Err(ScreenshotError::CanvasUnavailable)),
            Err(ScreenshotError::Cancelled)
        );
        assert_eq!(store.pending_count(), 1);

        let png = tiny_png(32, 24);
        let capture = ScreenshotCapture {
            width: 32,
            height: 24,
            bytes: Arc::new(png.clone()),
            viewport: sample_viewport(),
            document_height: 1200.0,
            clamped: true,
            moved: true,
        };
        store
            .resolve("doc-a", "req-1", Ok(capture.clone()))
            .unwrap();
        assert_eq!(store.pending_count(), 0);
        // Duplicate reply is rejected.
        assert_eq!(
            store.resolve("doc-a", "req-1", Ok(capture.clone())),
            Err(ScreenshotError::Cancelled)
        );
        let resolved = rx.try_recv().unwrap().unwrap();
        assert_eq!(resolved, capture);
        assert_eq!(resolved.metadata().size, png.len());
        assert!(resolved.metadata().clamped);

        // finish_turn cancels pending entries for that turn without touching others.
        let mut rx_turn2 = store.begin("doc-a", "turn-2", "req-2".into());
        let mut rx_turn3 = store.begin("doc-a", "turn-3", "req-3".into());
        store.finish_turn("turn-2");
        assert_eq!(store.pending_count(), 1);
        assert!(rx_turn2.try_recv().is_err());
        assert_eq!(
            store.resolve("doc-a", "req-2", Err(ScreenshotError::CanvasUnavailable)),
            Err(ScreenshotError::Cancelled)
        );
        store
            .resolve("doc-a", "req-3", Err(ScreenshotError::CanvasPainting))
            .unwrap();
        assert_eq!(
            rx_turn3.try_recv().unwrap(),
            Err(ScreenshotError::CanvasPainting)
        );
        assert_eq!(store.pending_count(), 0);
    }
}
