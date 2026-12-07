//! Rendered-document inspection (SYS-PAP-052, DET-PAP-072).
//!
//! The canvas frame is the only participant that knows how the document
//! actually laid out, so `scroll_document` and `inspect_viewport` are answered
//! there and carried back over the same mid-turn pending-request boundary that
//! upload, symlink, and folder consent already use: the tool loop mints a
//! request id, emits an event on the open turn stream, and awaits a `oneshot`
//! that an authenticated response route resolves.
//!
//! Nothing here rasterizes. Measured geometry answers the clipping, overlap,
//! and spacing questions more precisely than a picture would (DD-061), works
//! with providers that drop image parts, and adds no transmission.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

/// How long the tool loop waits for the browser to measure and reply. Long
/// enough for a slow repaint, short enough that a closed tab cannot strand a
/// turn.
pub const INSPECT_TIMEOUT_SECS: u64 = 20;

/// DET-PAP-478 (issue #2115): shorter timeout for finish-time runtime error
/// verification so an unresponsive canvas degrades cleanly without stalling.
pub const SCRIPT_VERIFY_TIMEOUT_SECS: u64 = 5;

/// Upper bound on reported elements (DET-PAP-072). A long document is inspected
/// incrementally rather than in one unbounded payload.
pub const MAX_ELEMENTS: usize = 40;

/// DET-PAP-478 (issue #2115): upper bounds on captured live canvas JavaScript
/// diagnostics.
pub const MAX_SCRIPT_DIAGNOSTICS: usize = 30;
pub const MAX_DIAGNOSTIC_MESSAGE_CHARS: usize = 500;
pub const MAX_DIAGNOSTIC_STACK_CHARS: usize = 800;

/// What the model asked the canvas to do.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum InspectRequest {
    /// Scroll a stable element id into view.
    ScrollToId { id: String },
    /// Scroll to a document-relative position: `start`, `end`, or a 0..1
    /// fraction already validated by the caller.
    ScrollToPosition { position: String },
    /// Measure whatever is currently visible.
    Inspect,
}

/// One measured element, in document coordinates so a rectangle stays
/// comparable across scroll positions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MeasuredElement {
    /// Document-order position reported by the frame. Internal: the canvas has
    /// no `data-pid` (they are stripped before the body reaches it), so the
    /// frame can only report positions and the server resolves them.
    #[serde(default, skip_serializing)]
    pub index: usize,
    /// Stable editing id, resolved server-side from the annotated tree so the
    /// model can act on what it measured — `replace_element` takes this id.
    #[serde(default)]
    pub id: String,
    pub tag: String,
    pub rect: Rect,
    /// True when the element's own content overflows its box.
    pub clipped: bool,
    /// Positions of overlapping blocks, as reported by the frame.
    #[serde(default, skip_serializing)]
    pub overlap_indexes: Vec<usize>,
    /// Stable ids of other visible blocks this one overlaps.
    #[serde(default)]
    pub overlaps: Vec<String>,
    pub font: FontFacts,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FontFacts {
    pub size: String,
    pub weight: String,
    pub color: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticLevel {
    Error,
    Warn,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticKind {
    Exception,
    #[serde(rename = "unhandledrejection")]
    UnhandledRejection,
    Console,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScriptDiagnostic {
    pub level: DiagnosticLevel,
    pub kind: DiagnosticKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(default = "default_diagnostic_count")]
    pub count: u32,
}

fn default_diagnostic_count() -> u32 {
    1
}

fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The frame's reply. `viewport` is the visible rectangle in document
/// coordinates; `elements` are the blocks intersecting it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InspectReport {
    pub viewport: Rect,
    pub document_height: f64,
    pub elements: Vec<MeasuredElement>,
    /// True when more elements were visible than [`MAX_ELEMENTS`].
    #[serde(default)]
    pub truncated: bool,
    /// Total visible blocks before truncation.
    #[serde(default)]
    pub total: usize,
    /// Set when a requested position was outside the document and was moved to
    /// the nearest valid one.
    #[serde(default)]
    pub clamped: bool,
    /// Whether the scroll actually moved the view, measured in the frame either
    /// side of the move. Internal: it feeds the tool-loop guard, which treats
    /// reaching new content as progress rather than as another stale read.
    #[serde(default, skip_serializing)]
    pub moved: bool,
    /// DET-PAP-478 (issue #2115): captured authored-JavaScript diagnostics from
    /// the live canvas, omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script_diagnostics: Vec<ScriptDiagnostic>,
    /// Total captured diagnostic occurrences before deduplication/capping.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub script_diagnostics_total: usize,
    /// True when distinct diagnostics exceeded [`MAX_SCRIPT_DIAGNOSTICS`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub script_diagnostics_truncated: bool,
}

/// Why an inspection could not be answered. The model is told plainly rather
/// than handed invented geometry.
#[derive(Debug, Clone, PartialEq)]
pub enum InspectError {
    /// No canvas is open, or it belongs to another document.
    CanvasUnavailable,
    /// The canvas is mid-repaint; measuring now would report a transient state.
    CanvasPainting,
    /// The browser did not reply within [`INSPECT_TIMEOUT_SECS`].
    TimedOut,
    /// The requested element id is not in the rendered document.
    UnknownId(String),
    /// The turn ended, or the request was superseded.
    Cancelled,
}

impl std::fmt::Display for InspectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InspectError::CanvasUnavailable => write!(
                f,
                "the document canvas is not open, so the rendered layout cannot be measured"
            ),
            InspectError::CanvasPainting => write!(
                f,
                "the document canvas is still painting; ask again after the edit settles"
            ),
            InspectError::TimedOut => write!(
                f,
                "the document canvas did not respond within {INSPECT_TIMEOUT_SECS}s; no layout was measured"
            ),
            InspectError::UnknownId(id) => write!(
                f,
                "no rendered element has id '{id}' — call get_outline for current ids"
            ),
            InspectError::Cancelled => {
                write!(f, "the inspection was cancelled before the canvas replied")
            }
        }
    }
}

/// The reply the response route hands back to the waiting tool call.
pub type InspectOutcome = Result<InspectReport, InspectError>;

struct Pending {
    document_id: String,
    turn_id: String,
    sender: oneshot::Sender<InspectOutcome>,
}

/// Registry of inspections awaiting a browser reply.
#[derive(Default)]
pub struct CanvasInspectStore {
    pending: Mutex<HashMap<String, Pending>>,
}

impl CanvasInspectStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a request id and the receiver the tool call awaits.
    pub fn begin(
        &self,
        document_id: &str,
        turn_id: &str,
        request_id: String,
    ) -> oneshot::Receiver<InspectOutcome> {
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().expect("inspect lock poisoned").insert(
            request_id,
            Pending {
                document_id: document_id.to_string(),
                turn_id: turn_id.to_string(),
                sender,
            },
        );
        receiver
    }

    /// Resolve a pending inspection from the authenticated response route. The
    /// document must match, so a reply cannot be redirected at another turn.
    pub fn resolve(
        &self,
        document_id: &str,
        request_id: &str,
        outcome: InspectOutcome,
    ) -> Result<(), InspectError> {
        let mut pending = self.pending.lock().expect("inspect lock poisoned");
        if pending
            .get(request_id)
            .is_none_or(|request| request.document_id != document_id)
        {
            // Already resolved, superseded, or never ours: a late reply is
            // dropped rather than applied to a newer request.
            return Err(InspectError::Cancelled);
        }
        let request = pending.remove(request_id).expect("pending request checked");
        drop(pending);
        request
            .sender
            .send(outcome)
            .map_err(|_| InspectError::Cancelled)
    }

    /// Drop every request belonging to a finished turn, so a late reply can
    /// never resolve something a later turn is waiting on.
    pub fn finish_turn(&self, turn_id: &str) {
        self.pending
            .lock()
            .expect("inspect lock poisoned")
            .retain(|_, request| request.turn_id != turn_id);
    }

    #[cfg(test)]
    pub fn pending_count(&self) -> usize {
        self.pending.lock().expect("inspect lock poisoned").len()
    }
}

/// Unguessable request id, so a reply cannot be forged against a pending turn.
pub fn new_request_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

/// DET-PAP-072: validate the model's `scroll_document` arguments into a request.
/// Exactly one of `id`/`position` is required, and a fraction must be finite and
/// within 0..1 before it ever reaches the browser.
pub fn parse_scroll_request(arguments: &serde_json::Value) -> Result<InspectRequest, String> {
    let id = arguments.get("id").and_then(|v| v.as_str());
    // OpenAI strict schemas keep optional properties present and nullable.
    // A null selector is semantically omitted, not a second supplied value.
    let position = arguments.get("position").filter(|value| !value.is_null());
    match (id, position) {
        (Some(_), Some(_)) => Err("pass either id or position, not both".to_string()),
        (None, None) => Err("pass either id or position".to_string()),
        (Some(id), None) => {
            if id.trim().is_empty() {
                return Err("id must not be empty".to_string());
            }
            Ok(InspectRequest::ScrollToId { id: id.to_string() })
        }
        (None, Some(position)) => {
            if let Some(text) = position.as_str() {
                return match text {
                    "start" | "end" => Ok(InspectRequest::ScrollToPosition {
                        position: text.to_string(),
                    }),
                    other => Err(format!(
                        "position must be \"start\", \"end\", or a number from 0 to 1, got '{other}'"
                    )),
                };
            }
            let Some(fraction) = position.as_f64() else {
                return Err(
                    "position must be \"start\", \"end\", or a number from 0 to 1".to_string(),
                );
            };
            if !fraction.is_finite() {
                return Err("position must be a finite number".to_string());
            }
            // Passed through untouched: the frame clamps in pixel space and
            // reports `clamped`. A server-side pre-clamp here once made that
            // flag unreachable — every fraction arrived already in range, so
            // the frame's comparison could never differ and a model was never
            // told its request pointed past the document.
            Ok(InspectRequest::ScrollToPosition {
                position: fraction.to_string(),
            })
        }
    }
}

/// DET-PAP-072: replace the frame's document-order positions with the stable
/// editing ids from the annotated tree, so a model can act on what it measured
/// rather than having to re-derive the mapping from `get_outline`.
///
/// `strip` removes only the attribute, so the element sequence is identical
/// either side of it and a position resolves exactly. A position with no
/// corresponding element keeps a visibly positional placeholder rather than a
/// plausible-looking wrong id.
pub fn resolve_ids(report: &mut InspectReport, pids: &[String]) {
    let lookup = |index: usize| -> String {
        match pids.get(index) {
            Some(pid) if !pid.is_empty() => pid.clone(),
            _ => format!("#{index}"),
        }
    };
    for element in &mut report.elements {
        element.id = lookup(element.index);
        element.overlaps = element
            .overlap_indexes
            .iter()
            .map(|index| lookup(*index))
            .collect();
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_string();
    }
    if max_chars < 3 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

/// Bound a report before it reaches the model (DET-PAP-072 / DET-PAP-478).
pub fn bound_report(mut report: InspectReport) -> InspectReport {
    let total = report.elements.len();
    if total > MAX_ELEMENTS {
        report.elements.truncate(MAX_ELEMENTS);
        report.truncated = true;
    }
    // The frame reports what it saw; the server is the authority on the count
    // actually returned, so a frame cannot understate truncation.
    report.total = total.max(report.total);

    let diag_len = report.script_diagnostics.len();
    if diag_len > MAX_SCRIPT_DIAGNOSTICS {
        report.script_diagnostics.truncate(MAX_SCRIPT_DIAGNOSTICS);
        report.script_diagnostics_truncated = true;
    }
    for diag in &mut report.script_diagnostics {
        diag.message = truncate_chars(&diag.message, MAX_DIAGNOSTIC_MESSAGE_CHARS);
        diag.stack = diag
            .stack
            .take()
            .map(|stack| stack.trim().to_string())
            .filter(|stack| !stack.is_empty())
            .map(|stack| truncate_chars(&stack, MAX_DIAGNOSTIC_STACK_CHARS));
        if diag.count == 0 {
            diag.count = 1;
        }
    }
    let sum_counts: usize = report
        .script_diagnostics
        .iter()
        .map(|diag| diag.count as usize)
        .sum();
    report.script_diagnostics_total = report
        .script_diagnostics_total
        .max(diag_len)
        .max(sum_counts);
    report
}

/// DET-PAP-478: true when at least one error-level JavaScript diagnostic was captured.
pub fn has_script_errors(report: &InspectReport) -> bool {
    report
        .script_diagnostics
        .iter()
        .any(|diag| diag.level == DiagnosticLevel::Error)
}

/// DET-PAP-478: format captured diagnostics for finish-time repair prompts,
/// listing error-level items before accompanying warnings.
pub fn format_script_diagnostics_summary(report: &InspectReport) -> String {
    let mut ordered: Vec<&ScriptDiagnostic> = report.script_diagnostics.iter().collect();
    ordered.sort_by_key(|diag| match diag.level {
        DiagnosticLevel::Error => 0u8,
        DiagnosticLevel::Warn => 1u8,
    });
    let mut lines = Vec::new();
    for diag in ordered {
        let level = match diag.level {
            DiagnosticLevel::Error => "error",
            DiagnosticLevel::Warn => "warn",
        };
        let kind = match diag.kind {
            DiagnosticKind::Exception => "exception",
            DiagnosticKind::UnhandledRejection => "unhandledrejection",
            DiagnosticKind::Console => "console",
        };
        let mut loc = String::new();
        if let Some(line) = diag.line {
            loc.push_str(&format!(" line {line}"));
            if let Some(col) = diag.column {
                loc.push_str(&format!(", col {col}"));
            }
        }
        let repeat = if diag.count > 1 {
            format!(" (x{})", diag.count)
        } else {
            String::new()
        };
        lines.push(format!("- [{level} {kind}]{loc}{repeat}: {}", diag.message));
        if let Some(stack) = &diag.stack {
            let compact = truncate_chars(stack, 300).replace(['\r', '\n'], " | ");
            lines.push(format!("  stack: {compact}"));
        }
    }
    if report.script_diagnostics_truncated {
        lines.push(format!(
            "- (... additional diagnostics omitted; total observed: {})",
            report.script_diagnostics_total
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(n: usize) -> InspectReport {
        InspectReport {
            viewport: Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            document_height: 5000.0,
            elements: (0..n)
                .map(|i| MeasuredElement {
                    index: i,
                    id: format!("p{i}"),
                    tag: "p".into(),
                    rect: Rect {
                        x: 0.0,
                        y: i as f64 * 20.0,
                        width: 700.0,
                        height: 18.0,
                    },
                    clipped: false,
                    overlap_indexes: Vec::new(),
                    overlaps: Vec::new(),
                    font: FontFacts {
                        size: "16px".into(),
                        weight: "400".into(),
                        color: "rgb(0, 0, 0)".into(),
                    },
                })
                .collect(),
            truncated: false,
            total: n,
            clamped: false,
            moved: false,
            script_diagnostics: Vec::new(),
            script_diagnostics_total: 0,
            script_diagnostics_truncated: false,
        }
    }

    /// UT-PAP-085 (traces to DET-PAP-072): results are capped and truncation is
    /// reported honestly with the real total.
    #[test]
    fn bounds_results_and_reports_the_true_total() {
        let bounded = bound_report(report(MAX_ELEMENTS + 15));
        assert_eq!(bounded.elements.len(), MAX_ELEMENTS);
        assert!(bounded.truncated);
        assert_eq!(bounded.total, MAX_ELEMENTS + 15);

        let small = bound_report(report(3));
        assert_eq!(small.elements.len(), 3);
        assert!(!small.truncated, "an unbounded result is not truncated");
        assert_eq!(small.total, 3);
    }

    /// UT-PAP-085: scroll arguments are validated before reaching the browser.
    #[test]
    fn validates_scroll_arguments() {
        use serde_json::json;
        // CONFORMANCE: REQ-PAP-103 / UT-PAP-085
        // COUNTEREXAMPLE: OpenAI supplies the unused strict-schema selector as
        // JSON null and Papyrus mistakes that null for a second selector.
        assert_eq!(
            parse_scroll_request(&json!({ "id": "p4", "position": null })).unwrap(),
            InspectRequest::ScrollToId { id: "p4".into() }
        );
        assert_eq!(
            parse_scroll_request(&json!({ "id": null, "position": "end" })).unwrap(),
            InspectRequest::ScrollToPosition {
                position: "end".into()
            }
        );
        assert!(parse_scroll_request(&json!({ "id": null, "position": null })).is_err());
        assert_eq!(
            parse_scroll_request(&json!({ "id": "p4" })).unwrap(),
            InspectRequest::ScrollToId { id: "p4".into() }
        );
        assert_eq!(
            parse_scroll_request(&json!({ "position": "start" })).unwrap(),
            InspectRequest::ScrollToPosition {
                position: "start".into()
            }
        );
        assert!(
            parse_scroll_request(&json!({})).is_err(),
            "one argument required"
        );
        assert!(
            parse_scroll_request(&json!({ "id": "p1", "position": "end" })).is_err(),
            "ambiguous request refused"
        );
        assert!(parse_scroll_request(&json!({ "id": "  " })).is_err());
        assert!(parse_scroll_request(&json!({ "position": "middle" })).is_err());
        // Out-of-range fractions pass through: the frame clamps in pixel
        // space and reports the clamp. Pre-clamping here made `clamped`
        // unreachable — the bug this pins.
        assert_eq!(
            parse_scroll_request(&json!({ "position": 1.8 })).unwrap(),
            InspectRequest::ScrollToPosition {
                position: "1.8".into()
            }
        );
        assert_eq!(
            parse_scroll_request(&json!({ "position": -3 })).unwrap(),
            InspectRequest::ScrollToPosition {
                position: "-3".into()
            }
        );
        let spec = crate::authoring::inspection_tool_specs()
            .into_iter()
            .find(|spec| spec.name == "scroll_document")
            .unwrap();
        for position in [1.8, -3.0] {
            assert!(
                crate::llm::validate_tool_arguments(&spec, &json!({ "position": position }))
                    .is_ok(),
                "shared pre-dispatch validation must preserve frame clamping"
            );
        }
    }

    /// UT-PAP-085: a reply for another document cannot resolve this request, and
    /// resolving twice fails closed instead of leaking.
    #[tokio::test]
    async fn resolves_only_the_matching_document_once() {
        let store = CanvasInspectStore::new();
        let rx = store.begin("doc-a", "turn-1", "req-1".into());
        assert_eq!(store.pending_count(), 1);

        assert_eq!(
            store.resolve("doc-b", "req-1", Ok(report(1))),
            Err(InspectError::Cancelled),
            "a reply for another document is refused"
        );
        assert_eq!(store.pending_count(), 1, "the request is still waiting");

        assert!(store.resolve("doc-a", "req-1", Ok(report(1))).is_ok());
        assert_eq!(store.pending_count(), 0);
        assert!(rx.await.expect("sender delivered").is_ok());

        assert_eq!(
            store.resolve("doc-a", "req-1", Ok(report(1))),
            Err(InspectError::Cancelled),
            "a late duplicate reply resolves nothing"
        );
    }

    /// UT-PAP-085: ending a turn drops its pending requests, so a late reply
    /// cannot resolve something a later turn awaits.
    #[tokio::test]
    async fn finishing_a_turn_clears_its_pending_requests() {
        let store = CanvasInspectStore::new();
        let rx = store.begin("doc-a", "turn-1", "req-1".into());
        // Held: a dropped receiver would itself fail the send, which is a
        // different condition from the turn being cleared.
        let _rx2 = store.begin("doc-a", "turn-2", "req-2".into());
        store.finish_turn("turn-1");

        assert_eq!(store.pending_count(), 1, "only turn-2 remains");
        assert!(rx.await.is_err(), "the dropped sender ends the wait");
        assert_eq!(
            store.resolve("doc-a", "req-1", Ok(report(1))),
            Err(InspectError::Cancelled)
        );
        assert!(store.resolve("doc-a", "req-2", Ok(report(1))).is_ok());
    }

    /// UT-PAP-085: every failure names its condition rather than implying a
    /// measurement happened.
    #[test]
    fn errors_explain_themselves_without_implying_geometry() {
        for error in [
            InspectError::CanvasUnavailable,
            InspectError::CanvasPainting,
            InspectError::TimedOut,
            InspectError::UnknownId("p9".into()),
            InspectError::Cancelled,
        ] {
            let text = error.to_string();
            assert!(!text.is_empty());
            assert!(
                !text.contains("0px") && !text.contains("rect"),
                "an error must not read like a measurement: {text}"
            );
        }
    }

    /// UT-PAP-085: positions become the stable ids a model can act on, and an
    /// unresolvable position stays visibly positional rather than becoming a
    /// plausible-looking wrong id.
    #[test]
    fn resolves_positions_into_stable_ids() {
        let pids: Vec<String> = ["p1", "p2", "p3", "p4"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut r = report(3);
        // Element 0 sits at document position 2 and overlaps position 3.
        r.elements[0].index = 2;
        r.elements[0].overlap_indexes = vec![3];
        // Element 1 points past the end of the tree.
        r.elements[1].index = 99;
        r.elements[1].overlap_indexes = vec![1];
        // Element 2 lands on an element the annotator never numbered.
        r.elements[2].index = 0;

        let mut with_gap = pids.clone();
        with_gap[0] = String::new();
        resolve_ids(&mut r, &with_gap);

        assert_eq!(r.elements[0].id, "p3", "position 2 is the third element");
        assert_eq!(r.elements[0].overlaps, vec!["p4".to_string()]);
        assert_eq!(
            r.elements[1].id, "#99",
            "an out-of-range position is not invented"
        );
        assert_eq!(r.elements[1].overlaps, vec!["p2".to_string()]);
        assert_eq!(
            r.elements[2].id, "#0",
            "an unnumbered element is not invented"
        );
    }

    /// UT-PAP-085: resolution is exact against a real annotated tree, so an id
    /// handed to the model addresses the element that was actually measured.
    #[test]
    fn resolved_ids_address_the_measured_element() {
        let annotated = crate::tools::annotate("<h1>Title</h1><p>Alpha</p><p>Beta</p>");
        let pids: Vec<String> = crate::tools::outline(&annotated)
            .into_iter()
            .map(|item| item.id)
            .collect();
        let mut r = report(1);
        r.elements[0].index = 2; // the second <p>
        resolve_ids(&mut r, &pids);

        // The resolved id must select exactly that element in the real tree.
        let edited = crate::tools::apply(
            &annotated,
            &crate::tools::EditOp::ReplaceElement {
                id: r.elements[0].id.clone(),
                html: "<p>Replaced</p>".into(),
            },
            true,
        )
        .expect("the resolved id addresses a real element");
        // The result stays annotated, so assert on content rather than markup.
        assert!(
            edited.contains("Replaced"),
            "the resolved id was edited: {edited}"
        );
        assert!(
            edited.contains("Alpha"),
            "only the measured element changed"
        );
        assert!(
            !edited.contains("Beta"),
            "the measured element was the second p"
        );
    }

    /// UT-PAP-1188: diagnostic bounds, JSON omission when empty, error vs warn
    /// classification, UTF-8-safe truncation, and summary formatting.
    #[test]
    fn ut_pap_1188_bounds_formats_and_omits_empty_script_diagnostics() {
        // CONFORMANCE: REQ-PAP-454 / UT-PAP-1188
        // COUNTEREXAMPLE: empty script_diagnostics pollutes InspectReport JSON,
        // has_script_errors treats warn as fatal, or multi-byte UTF-8 truncation panics.
        let empty = bound_report(report(1));
        let empty_json = serde_json::to_string(&empty).unwrap();
        assert!(
            !empty_json.contains("script_diagnostics"),
            "empty diagnostics must be omitted from JSON: {empty_json}"
        );
        assert!(!has_script_errors(&empty));

        let mut warn_only = report(1);
        warn_only.script_diagnostics = vec![ScriptDiagnostic {
            level: DiagnosticLevel::Warn,
            kind: DiagnosticKind::Console,
            message: "just a warning".into(),
            line: None,
            column: None,
            stack: None,
            count: 2,
        }];
        let warn_bounded = bound_report(warn_only);
        assert!(!has_script_errors(&warn_bounded));
        assert_eq!(warn_bounded.script_diagnostics_total, 2);

        let mut overflow = report(1);
        let long_utf8 = "é".repeat(MAX_DIAGNOSTIC_MESSAGE_CHARS + 50);
        let long_stack = "λ".repeat(MAX_DIAGNOSTIC_STACK_CHARS + 50);
        overflow.script_diagnostics = (0..(MAX_SCRIPT_DIAGNOSTICS + 5))
            .map(|i| ScriptDiagnostic {
                level: if i == 0 {
                    DiagnosticLevel::Warn
                } else {
                    DiagnosticLevel::Error
                },
                kind: if i == 1 {
                    DiagnosticKind::UnhandledRejection
                } else {
                    DiagnosticKind::Exception
                },
                message: if i == 1 {
                    long_utf8.clone()
                } else {
                    format!("msg {i}")
                },
                line: Some(i as u32 + 1),
                column: Some(4),
                stack: if i == 1 {
                    Some(long_stack.clone())
                } else {
                    Some("   ".into())
                },
                count: if i == 2 { 0 } else { 1 },
            })
            .collect();
        let bounded = bound_report(overflow);
        assert!(has_script_errors(&bounded));
        assert_eq!(bounded.script_diagnostics.len(), MAX_SCRIPT_DIAGNOSTICS);
        assert!(bounded.script_diagnostics_truncated);
        assert_eq!(bounded.script_diagnostics_total, MAX_SCRIPT_DIAGNOSTICS + 5);
        assert_eq!(
            bounded.script_diagnostics[1].message.chars().count(),
            MAX_DIAGNOSTIC_MESSAGE_CHARS
        );
        assert!(bounded.script_diagnostics[1].message.ends_with("..."));
        assert_eq!(
            bounded.script_diagnostics[1]
                .stack
                .as_ref()
                .unwrap()
                .chars()
                .count(),
            MAX_DIAGNOSTIC_STACK_CHARS
        );
        assert_eq!(bounded.script_diagnostics[0].stack, None);
        assert_eq!(bounded.script_diagnostics[2].count, 1);

        let summary = format_script_diagnostics_summary(&bounded);
        let err_pos = summary.find("[error unhandledrejection]").unwrap();
        let warn_pos = summary.find("[warn exception]").unwrap();
        assert!(err_pos < warn_pos, "errors must appear before warnings");
        assert!(summary.contains("additional diagnostics omitted"));
    }
}
