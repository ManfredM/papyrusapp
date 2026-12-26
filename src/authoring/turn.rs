//! Source-aware authoring turn orchestration and trust-boundary exchanges.

use super::tool_loop::{
    effective_request_char_budget, messages_total_chars, overflow_recovery_char_budget,
};
use super::*;

/// REQ-PAP-414 / DET-PAP-419 (issue #1687): the one extra request after an
/// empty final answer, and the reply when that answer is empty too.
pub(crate) const EMPTY_ANSWER_PROMPT: &str = "You ended without an answer. Answer the question now in plain text, using what you have already read. Do not change the document.";
pub(crate) const EMPTY_ANSWER_REPLY: &str =
    "The model gave no answer. Ask again, or try another model.";

pub(super) fn unwrap_call_tool(
    raw_call: &ToolCall,
    specs: &[ToolSpec],
) -> Result<ToolCall, String> {
    let Some(obj) = raw_call.arguments.as_object() else {
        return Err("error: call_tool expects {\"name\": ..., \"arguments\": {...}}".into());
    };
    if !obj.keys().all(|k| k == "name" || k == "arguments") {
        return Err("error: call_tool accepts only 'name' and 'arguments'".into());
    }
    let Some(inner_name) = obj
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return Err("error: call_tool requires non-empty string 'name'".into());
    };
    let Some(inner_args) = obj.get("arguments").filter(|v| v.is_object()) else {
        return Err("error: call_tool requires an object 'arguments'".into());
    };
    if matches!(
        inner_name,
        local_tools::CALL_TOOL | local_tools::SEARCH | super::guides::TOOL
    ) {
        return Err(format!(
            "error: '{inner_name}' must be invoked directly, not via call_tool"
        ));
    }
    if !specs.iter().any(|spec| spec.name == inner_name) {
        return Err(format!(
            "error: tool '{inner_name}' is not authorized in this conversation; use find_tools to discover available tools"
        ));
    }
    Ok(ToolCall {
        id: raw_call.id.clone(),
        name: inner_name.to_string(),
        arguments: inner_args.clone(),
        meta: raw_call.meta.clone(),
    })
}

pub(super) fn local_tool_argument_error(call: &ToolCall, specs: &[ToolSpec]) -> Option<String> {
    let spec = specs.iter().find(|spec| spec.name == call.name)?;
    crate::llm::validate_tool_arguments(spec, &call.arguments)
        .err()
        .map(|error| {
            let mut characters = error.chars();
            let mut error = characters.by_ref().take(1024).collect::<String>();
            if characters.next().is_some() {
                error.push('…');
            }
            let correction = if call.name == "file_read" {
                format!("; {}", model_tools::FILE_READ_VALID_ARGUMENTS)
            } else {
                String::new()
            };
            format!(
                "error: tool '{}' arguments failed local validation: {error}{correction}",
                call.name
            )
        })
}

// DET-PAP-020: recognize a malformed response, never execute its arguments.
pub(super) fn standalone_tool_text(text: &str, specs: &[ToolSpec]) -> bool {
    let text = text.trim();
    if !text.contains("```") && !text.contains("~~~") {
        let candidates = std::iter::once(text).chain(
            text.match_indices("\n\n")
                .map(|(index, _)| text[index + 2..].trim()),
        );
        for candidate in candidates {
            // REQ-PAP-021 / UT-PAP-639: an advertised name with an orphan
            // protocol closer is a malformed response, never an executable call.
            if ["</tool_call>", "</function>"].iter().any(|suffix| {
                candidate
                    .strip_suffix(suffix)
                    .is_some_and(|name| specs.iter().any(|spec| spec.name == name.trim()))
            }) {
                return true;
            }
            // DET-PAP-020: classify printed wrappers without decoding XML
            // parameters or promoting any content into dispatchable calls.
            if let Some(function) = candidate.strip_prefix("<function=") {
                if let Some((name, body)) = function.split_once('>') {
                    if specs.iter().any(|spec| spec.name == name)
                        && body
                            .strip_suffix("</function>")
                            .is_some_and(|inner| !inner.contains("</function>"))
                    {
                        return true;
                    }
                }
            }
            let candidate = candidate
                .strip_prefix("<tool_call>")
                .and_then(|inner| inner.strip_suffix("</tool_call>"))
                .unwrap_or(candidate);
            if let Ok(serde_json::Value::Object(object)) = serde_json::from_str(candidate) {
                if object.len() == 2
                    && object
                        .get("name")
                        .and_then(|value| value.as_str())
                        .is_some_and(|name| specs.iter().any(|spec| spec.name == name))
                    && object
                        .get("arguments")
                        .or_else(|| object.get("parameters"))
                        .is_some_and(serde_json::Value::is_object)
                {
                    return true;
                }
            }
        }
    }
    specs.iter().any(|spec| {
        let Some(tail) = text.strip_prefix(&format!("<{}", spec.name)) else {
            return false;
        };
        if !(tail.starts_with(char::is_whitespace)
            || tail.starts_with('/')
            || tail.starts_with('>'))
        {
            return false;
        }
        let mut quote = None;
        let mut escaped = false;
        for (index, character) in tail.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if let Some(delimiter) = quote {
                if character == '\\' {
                    escaped = true;
                } else if character == delimiter {
                    quote = None;
                }
            } else if character == '\'' || character == '"' {
                quote = Some(character);
            } else if character == '>' {
                let remainder = tail[index + 1..].trim();
                if remainder.is_empty() {
                    return true;
                }
                if tail[..index].trim_end().ends_with('/') {
                    return false;
                }
                let closing = format!("</{}>", spec.name);
                return remainder
                    .strip_suffix(&closing)
                    .is_some_and(|content| !content.contains(&closing));
            }
        }
        false
    })
}

fn emit_request_telemetry(events: &UnboundedSender<serde_json::Value>, step: &ToolChatStep) {
    for telemetry in &step.telemetry {
        let usage = telemetry.usage.as_ref();
        let details = usage.and_then(|value| value.details.as_ref());
        let _ = events.send(json!({
            "type": "model_request",
            "provider": telemetry.provider,
            "phase": telemetry.phase,
            "request_bytes": telemetry.request_bytes,
            "latency_ms": telemetry.latency_ms,
            "outcome": telemetry.outcome,
            "usage": {
                "input": usage.and_then(|value| value.input),
                "output": usage.and_then(|value| value.output),
                "total": usage.and_then(|value| value.total),
                "cached": usage.and_then(|value| value.cached),
                "cache_creation": usage.and_then(|value| value.cache_creation),
                "cache_creation_5m": details.and_then(|value| value.cache_creation_5m),
                "cache_creation_1h": details.and_then(|value| value.cache_creation_1h),
                "thinking_tokens": details.and_then(|value| value.thinking_tokens),
                "web_search_requests": details.and_then(|value| value.web_search_requests),
                "web_fetch_requests": details.and_then(|value| value.web_fetch_requests),
                "service_tier": details.and_then(|value| value.service_tier.as_deref()),
                "inference_geo": details.and_then(|value| value.inference_geo.as_deref()),
            }
        }));
    }
}

/// File-delivery context for a source-aware authoring turn.
#[derive(Clone)]
pub struct UploadContext<'a> {
    pub sources: &'a LocalSourceStore,
    pub document_id: &'a str,
    pub turn_id: &'a str,
    pub capability: &'a crate::config::FileUploadCapability,
    pub model_id: &'a str,
    pub model_label: &'a str,
    pub destination: &'a str,
    pub provider: &'a str,
    pub auto_approve_uploads: bool,
}

/// DET-PAP-262: the native website browser is a distinct capability from the
/// visible editor WebView. It is only supplied after the native protocol
/// handshake and image-input gates have passed.
#[derive(Clone)]
pub struct BrowserContext<'a> {
    pub store: &'a crate::website_browser::WebsiteBrowserStore,
    pub document_id: &'a str,
    pub turn_id: &'a str,
    pub capability: &'a crate::config::FileUploadCapability,
    pub model_id: &'a str,
    pub model_label: &'a str,
    pub destination: &'a str,
    pub provider: &'a str,
}

/// DET-PAP-072 / DET-PAP-453 / DET-PAP-478: what the inspection, live
/// screenshot, and finish-time JS diagnostic tools need to reach the browser
/// canvas and native screenshot host.
#[derive(Clone, Copy)]
pub struct InspectContext<'a> {
    pub store: &'a crate::canvas_inspect::CanvasInspectStore,
    pub screenshot: Option<&'a crate::document_screenshot::DocumentScreenshotStore>,
    pub document_id: &'a str,
    pub turn_id: &'a str,
    pub auto_verify_scripts: bool,
}

/// REQ-PAP-021 / issue #448: the document-bound decision store that can pause
/// this exact loop future without serializing any of its working state.
pub struct LoopContinuationContext<'a> {
    pub store: &'a std::sync::Arc<crate::tool_loop_continuation::LoopContinuationStore>,
    pub identity_scope: &'a str,
    pub document_id: &'a str,
}

/// REQ-PAP-439 / DET-PAP-455: what `generate_illustration` needs to re-check
/// live Settings, enforce the local-writing cloud privacy boundary, and
/// invoke the configured illustration backend.
#[derive(Clone)]
pub(crate) struct IllustrationContext<'a> {
    pub tool_settings: &'a crate::tool_controls::ToolSettingsStore,
    pub models: &'a crate::model_registry::ModelRegistry,
    pub consent: &'a crate::illustrations::consent::IllustrationConsentStore,
    pub document_id: &'a str,
    pub turn_id: &'a str,
    pub writing_provider: &'a str,
    pub writing_model_label: &'a str,
    pub backend_override: Option<std::sync::Arc<dyn crate::illustrations::IllustrationBackend>>,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub struct ActiveVersionView {
    #[serde(default)]
    pub viewing_version: Option<u64>,
    #[serde(default)]
    pub compare_from: Option<String>,
    #[serde(default)]
    pub compare_to: Option<String>,
}

impl ActiveVersionView {
    pub fn prompt_note(&self) -> Option<String> {
        let focus = match (
            self.viewing_version,
            self.compare_from.as_deref(),
            self.compare_to.as_deref(),
        ) {
            (_, Some(from), Some(to)) => Some(format!("comparing {from} and {to}")),
            (Some(v), _, _) => Some(format!("viewing Version {v}")),
            _ => None,
        }?;
        Some(format!(
            "Active version view context: the author is currently {focus}. Historical versions are immutable and read-only. Answer questions about the viewed version(s) accurately using list_versions, compare_versions, or version-scoped get_outline/read_element/find_in_document; if the author requests edits (such as bringing back a passage), apply them strictly to the current working document."
        ))
    }
}

#[derive(Clone)]
pub(crate) struct VersionContext<'a> {
    pub runtime: &'a crate::identities::IdentityRuntime,
    pub document_id: &'a str,
    pub live_conversations: Option<&'a crate::conversation_live::LiveConversationTracker>,
}

pub(crate) fn dispatch_version_tool(
    call: &ToolCall,
    versions: Option<&VersionContext<'_>>,
    local_budget: bool,
) -> Option<String> {
    let budget = if local_budget {
        tools::LOCAL_PAGE_BUDGET
    } else {
        tools::READ_BUDGET
    };
    match call.name.as_str() {
        "list_versions" => {
            let Some(ctx) = versions else {
                return Some("error: version history is unavailable in this context".into());
            };
            Some(
                match crate::document_versions::timeline_for_document(ctx.runtime, ctx.document_id)
                {
                    Ok(timeline) => crate::document_versions::format_timeline_for_model(&timeline),
                    Err(err) => format!("error: {err}"),
                },
            )
        }
        "compare_versions" => {
            let Some(ctx) = versions else {
                return Some("error: version comparison is unavailable in this context".into());
            };
            let from_raw = match arg_str(call, "from") {
                Ok(v) => v,
                Err(m) => return Some(format!("error: {m}")),
            };
            let to_raw = match arg_str(call, "to") {
                Ok(v) => v,
                Err(m) => return Some(format!("error: {m}")),
            };
            let offset = call
                .arguments
                .get("offset")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let from = match crate::document_versions::VersionSelector::parse(&from_raw) {
                Ok(s) => s,
                Err(e) => return Some(format!("error: {e}")),
            };
            let to = match crate::document_versions::VersionSelector::parse(&to_raw) {
                Ok(s) => s,
                Err(e) => return Some(format!("error: {e}")),
            };
            Some(
                match crate::document_versions::diff_versions(
                    ctx.runtime,
                    ctx.document_id,
                    from,
                    to,
                ) {
                    Ok(diff) => diff.format_for_model(offset, budget),
                    Err(err) => format!("error: {err}"),
                },
            )
        }
        "get_outline" | "read_element" | "find_in_document" => {
            let version_val = call.arguments.get("version").filter(|v| !v.is_null())?;
            if call
                .arguments
                .get("source_id")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.is_empty())
            {
                return Some("error: version cannot be combined with source_id".into());
            }
            let Some(version_num) = version_val.as_u64() else {
                return Some("error: version must be a non-negative integer".into());
            };
            let Some(ctx) = versions else {
                return Some(
                    "error: historical version inspection is unavailable in this context".into(),
                );
            };
            let loaded = match crate::document_versions::load_version(
                ctx.runtime,
                ctx.document_id,
                crate::document_versions::VersionSelector::Version(version_num),
            ) {
                Ok(loaded) => loaded,
                Err(err) => return Some(format!("error: {err}")),
            };
            let annotated = tools::annotate(&loaded.body_html);
            let text = match call.name.as_str() {
                "get_outline" => outline_part(&annotated, call, budget).result_text,
                "find_in_document" => {
                    let query = match arg_str(call, "query") {
                        Ok(q) => q,
                        Err(m) => return Some(format!("error: {m}")),
                    };
                    let limit = call.arguments.get("limit").and_then(|v| v.as_i64());
                    match tools::find_in_document(&annotated, &query, limit) {
                        Ok(found) => found,
                        Err(m) => format!("error: {m}"),
                    }
                }
                "read_element" => {
                    let id = match arg_str(call, "id") {
                        Ok(i) => i,
                        Err(m) => return Some(format!("error: {m}")),
                    };
                    let offset = call
                        .arguments
                        .get("offset")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as usize;
                    match tools::read_element(&annotated, &id) {
                        Ok(html) => match tools::element_page(
                            &id,
                            &crate::doc_images::substitute(&html),
                            offset,
                        ) {
                            Ok(part) => part,
                            Err(m) => format!("error: {m}"),
                        },
                        Err(err) => format!("error: {err}"),
                    }
                }
                _ => unreachable!(),
            };
            Some(text)
        }
        _ => None,
    }
}

/// DET-PAP-453: emit a `canvas_screenshot_required` event on the turn stream
/// and await the native host's validated PNG capture.
async fn run_document_screenshot(
    call: &ToolCall,
    inspect: InspectContext<'_>,
    store: &crate::document_screenshot::DocumentScreenshotStore,
    annotated: &str,
    events: &UnboundedSender<serde_json::Value>,
) -> Result<crate::document_screenshot::ScreenshotCapture, String> {
    use crate::document_screenshot::{
        new_request_id, parse_screenshot_request, ScreenshotAction, ScreenshotError,
        SCREENSHOT_TIMEOUT_SECS,
    };

    let request = parse_screenshot_request(&call.arguments)
        .map_err(|message| format!("bad tool arguments: {message}"))?;

    let action = match &request {
        ScreenshotAction::Capture => json!({ "action": "capture" }),
        ScreenshotAction::ScrollToId { id } => {
            let pids: Vec<String> = tools::outline(annotated)
                .into_iter()
                .map(|item| item.id)
                .collect();
            let Some(index) = pids.iter().position(|pid| pid == id) else {
                return Err(ScreenshotError::UnknownId(id.clone()).to_string());
            };
            json!({ "action": "scroll_to_index", "id": id, "index": index })
        }
        ScreenshotAction::ScrollToPosition { position } => {
            json!({ "action": "scroll_to_position", "position": position })
        }
    };

    let request_id = new_request_id();
    let receiver = store.begin(inspect.document_id, inspect.turn_id, request_id.clone());
    let mut event = json!({
        "type": "canvas_screenshot_required",
        "request_id": request_id,
        "document_id": inspect.document_id,
    });
    if let (serde_json::Value::Object(map), serde_json::Value::Object(fields)) =
        (&mut event, action)
    {
        map.extend(fields);
    }
    let _ = events.send(event);

    match tokio::time::timeout(
        std::time::Duration::from_secs(SCREENSHOT_TIMEOUT_SECS),
        receiver,
    )
    .await
    {
        Ok(Ok(Ok(capture))) => Ok(capture),
        Ok(Ok(Err(error))) => Err(error.to_string()),
        Ok(Err(_)) => Err(ScreenshotError::Cancelled.to_string()),
        Err(_) => {
            let _ = store.resolve(
                inspect.document_id,
                &request_id,
                Err(ScreenshotError::TimedOut),
            );
            Err(ScreenshotError::TimedOut.to_string())
        }
    }
}

/// DET-PAP-072: emit an inspection request on the turn stream and await the
/// canvas reply. Every failure names its condition; no geometry is ever
/// synthesized, and a timeout drops the pending request rather than leaking it.
async fn run_inspection(
    call: &ToolCall,
    inspect: Option<InspectContext<'_>>,
    annotated: &str,
    events: &UnboundedSender<serde_json::Value>,
) -> (String, bool) {
    use crate::canvas_inspect::{
        bound_report, parse_scroll_request, resolve_ids, InspectError, InspectRequest,
        INSPECT_TIMEOUT_SECS,
    };

    let Some(context) = inspect else {
        return (format!("error: {}", InspectError::CanvasUnavailable), false);
    };
    let request = if call.name == "inspect_viewport" {
        InspectRequest::Inspect
    } else {
        match parse_scroll_request(&call.arguments) {
            Ok(request) => request,
            Err(message) => return (format!("error: bad tool arguments: {message}"), false),
        }
    };

    // One outline pass serves both directions of the id mapping: the model's
    // ids resolve to document-order positions on the way out, and the frame's
    // positions resolve back to ids on the way in. The frame itself can do
    // neither — `strip` removes `data-pid` before the body reaches it, which
    // is why a frame-side `[data-pid=…]` lookup silently matched nothing.
    let pids: Vec<String> = tools::outline(annotated)
        .into_iter()
        .map(|item| item.id)
        .collect();

    let action = match &request {
        InspectRequest::ScrollToId { id } => {
            let Some(index) = pids.iter().position(|pid| pid == id) else {
                // Refused here, against the authoritative tree, rather than
                // spending a browser round trip to learn the same thing.
                return (
                    format!("error: {}", InspectError::UnknownId(id.clone())),
                    false,
                );
            };
            json!({ "action": "scroll_to_index", "id": id, "index": index })
        }
        InspectRequest::ScrollToPosition { position } => {
            json!({ "action": "scroll_to_position", "position": position })
        }
        InspectRequest::Inspect => json!({ "action": "inspect" }),
    };

    let request_id = crate::canvas_inspect::new_request_id();
    let receiver = context
        .store
        .begin(context.document_id, context.turn_id, request_id.clone());
    let mut event = json!({
        "type": "canvas_inspect_required",
        "request_id": request_id,
        "document_id": context.document_id,
    });
    if let (serde_json::Value::Object(map), serde_json::Value::Object(fields)) =
        (&mut event, action)
    {
        map.extend(fields);
    }
    let _ = events.send(event);

    match tokio::time::timeout(
        std::time::Duration::from_secs(INSPECT_TIMEOUT_SECS),
        receiver,
    )
    .await
    {
        Ok(Ok(Ok(report))) => {
            let moved = report.moved;
            let mut bounded = bound_report(report);
            // The frame can only report positions; give the model the stable
            // ids it can pass straight to an editing tool.
            resolve_ids(&mut bounded, &pids);
            let text = serde_json::to_string(&bounded)
                .unwrap_or_else(|_| format!("error: {}", InspectError::Cancelled));
            (text, moved)
        }
        Ok(Ok(Err(error))) => (format!("error: {error}"), false),
        // The sender was dropped: the turn ended or the request was superseded.
        Ok(Err(_)) => (format!("error: {}", InspectError::Cancelled), false),
        Err(_) => {
            // Drop the abandoned request so a late reply cannot resolve it.
            let _ = context.store.resolve(
                context.document_id,
                &request_id,
                Err(InspectError::TimedOut),
            );
            (format!("error: {}", InspectError::TimedOut), false)
        }
    }
}

/// DET-PAP-478 (issue #2115): query the live canvas for captured JavaScript
/// runtime diagnostics at turn finish, bounded to `SCRIPT_VERIFY_TIMEOUT_SECS`.
/// Unavailable, painting, cancelled, or timed-out canvases degrade cleanly.
async fn collect_script_diagnostics(
    inspect: InspectContext<'_>,
    events: &UnboundedSender<serde_json::Value>,
) -> Option<crate::canvas_inspect::InspectReport> {
    use crate::canvas_inspect::{
        bound_report, new_request_id, InspectError, SCRIPT_VERIFY_TIMEOUT_SECS,
    };

    let request_id = new_request_id();
    let receiver = inspect
        .store
        .begin(inspect.document_id, inspect.turn_id, request_id.clone());
    let _ = events.send(json!({
        "type": "canvas_inspect_required",
        "request_id": request_id,
        "document_id": inspect.document_id,
        "action": "inspect",
    }));

    match tokio::time::timeout(
        std::time::Duration::from_secs(SCRIPT_VERIFY_TIMEOUT_SECS),
        receiver,
    )
    .await
    {
        Ok(Ok(Ok(report))) => Some(bound_report(report)),
        Ok(Ok(Err(_))) | Ok(Err(_)) => None,
        Err(_) => {
            let _ = inspect.store.resolve(
                inspect.document_id,
                &request_id,
                Err(InspectError::TimedOut),
            );
            None
        }
    }
}

/// DET-PAP-262: turn a model request into a correlated native-host request and
/// return only a validated PNG. A successful approval is chat-scoped and is
/// therefore reused for every later site in this document/model destination.
async fn run_website_browser(
    call: &ToolCall,
    browser: Option<&BrowserContext<'_>>,
    events: &UnboundedSender<serde_json::Value>,
) -> Result<crate::website_browser::WebsiteCapture, String> {
    use crate::website_browser::{
        parse_position, resolve_public_url, WebsiteAction, WebsiteConsentDecision,
        REQUEST_TIMEOUT_SECS,
    };

    let context = browser.ok_or_else(|| "native website browser is unavailable".to_string())?;
    let fingerprint = context
        .capability
        .fingerprint(context.provider, context.destination);
    let approved = context
        .store
        .preapproved(context.document_id, context.destination, &fingerprint)
        .map_err(|error| error.to_string())?;
    if !approved {
        let (prompt, receiver) = context
            .store
            .begin_consent(
                context.document_id,
                context.turn_id,
                context.destination,
                &fingerprint,
                context.model_id,
                context.model_label,
                context.provider,
                crate::config::in_process(context.provider),
            )
            .map_err(|error| error.to_string())?;
        let _ = events.send(json!({
            "type": "website_consent_required",
            "request_id": prompt.request_id,
            "model_id": prompt.model_id,
            "model_label": prompt.model_label,
            "destination": prompt.destination,
            "provider": prompt.provider,
            "local": prompt.local,
        }));
        let decision = tokio::time::timeout(std::time::Duration::from_secs(300), receiver)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(WebsiteConsentDecision::Deny);
        if decision != WebsiteConsentDecision::Chat {
            return Err("user did not approve website access for this chat".into());
        }
    }

    let action = if call.name == "open_website" {
        let url = arg_str(call, "url")?;
        WebsiteAction::Open {
            url: resolve_public_url(&url)
                .await
                .map_err(|error| error.to_string())?,
        }
    } else {
        let position = call
            .arguments
            .get("position")
            .ok_or_else(|| "position is required".to_string())?;
        WebsiteAction::Inspect {
            position: parse_position(position)?,
        }
    };
    let (request, receiver) = context
        .store
        .begin_request(context.document_id, context.turn_id, action)
        .map_err(|error| error.to_string())?;
    let request_id = request.request_id.clone();
    let _ = events.send(json!({ "type": "website_browser_request", "request": request }));
    let capture = match tokio::time::timeout(
        std::time::Duration::from_secs(REQUEST_TIMEOUT_SECS),
        receiver,
    )
    .await
    {
        Ok(Ok(Ok(capture))) => capture,
        Ok(Ok(Err(error))) => return Err(error.to_string()),
        Ok(Err(_)) => return Err("native website browser stopped before replying".into()),
        Err(_) => {
            let _ = context.store.fail(
                context.document_id,
                &request_id,
                "native website browser timed out".into(),
            );
            return Err("native website browser timed out".into());
        }
    };
    let _ = events.send(json!({
        "type": "website_capture",
        "capture": &capture.metadata,
        "image_url": format!(
            "/api/documents/{}/website-captures/{}",
            context.document_id, capture.metadata.capture_id
        ),
    }));
    Ok(capture)
}

#[allow(clippy::too_many_arguments)]
pub async fn run_tool_loop_with_sources_and_browser(
    llm: &dyn LlmClient,
    messages: Vec<ToolMessage>,
    specs: &[ToolSpec],
    initial_body: String,
    first: ToolChatStep,
    events: &UnboundedSender<serde_json::Value>,
    loop_config: ToolLoopConfig,
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
    sources: Option<(&LocalSourceStore, &str, &SearchLimits)>,
    // DD-112: whether the selected model may *read* the sources. The source
    // store itself is supplied regardless, because `insert_image`'s local
    // placement needs it under every model.
    read_tools: bool,
    upload: Option<UploadContext<'_>>,
    inspect: Option<InspectContext<'_>>,
    browser: Option<BrowserContext<'_>>,
    // DET-PAP-157: the design catalog and the current design's name, so
    // `apply_design` can validate strictly and name what it replaces; the
    // current title lets `rename_document` name it too (issue #1443).
    design: Option<(&crate::designs::DesignCatalog, &str, &str)>,
    continuation: Option<LoopContinuationContext<'_>>,
    emit_reasoning_summary: bool,
    // DET-PAP-020 3d (DD-068 revised): the turn's provider-held chain, present
    // only when the selected entry opted in. Threaded through every loop call;
    // creation, disclosure, and deletion belong to the route.
    chain: Option<&mut ChainState>,
) -> Result<ToolLoopResult, LlmError> {
    run_conversation_tool_loop(
        llm,
        messages,
        specs,
        initial_body,
        first,
        events,
        loop_config,
        strict,
        history,
        components,
        plugins,
        sources,
        read_tools,
        upload,
        inspect,
        browser,
        design,
        continuation,
        emit_reasoning_summary,
        chain,
        None,
        None,
        None,
    )
    .await
}

/// A restricted content domain supplies tools; inference and loop policy stay shared.
#[async_trait::async_trait]
pub(crate) trait ConversationDomain: Send + Sync {
    /// Optional domain events share the primary conversation transport.
    fn attach_events(&self, _events: UnboundedSender<serde_json::Value>) {}
    fn check_live(&self) -> Result<(), LlmError>;
    /// DET-PAP-355: admission precedes every dispatch, including plugin effects.
    fn authorize_call(&self, _call: &ToolCall, _annotated: &str) -> Result<(), String> {
        Ok(())
    }
    fn is_write(&self, name: &str) -> bool;
    fn handles(&self, name: &str) -> bool;
    fn has_changes(&self) -> bool;
    async fn dispatch(&self, call: &ToolCall) -> Result<(String, bool), LlmError>;
    /// REQ-PAP-414 / DET-PAP-419 (issue #1687): whether the turn's reply is
    /// shown to the author. Background summaries handle an empty answer
    /// themselves and get neither the extra request nor the plain note.
    fn answers_author(&self) -> bool {
        true
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_conversation_tool_loop(
    llm: &dyn LlmClient,
    messages: Vec<ToolMessage>,
    specs: &[ToolSpec],
    initial_body: String,
    first: ToolChatStep,
    events: &UnboundedSender<serde_json::Value>,
    loop_config: ToolLoopConfig,
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
    sources: Option<(&LocalSourceStore, &str, &SearchLimits)>,
    read_tools: bool,
    upload: Option<UploadContext<'_>>,
    inspect: Option<InspectContext<'_>>,
    browser: Option<BrowserContext<'_>>,
    design: Option<(&crate::designs::DesignCatalog, &str, &str)>,
    continuation: Option<LoopContinuationContext<'_>>,
    emit_reasoning_summary: bool,
    chain: Option<&mut ChainState>,
    domain: Option<&dyn ConversationDomain>,
    library: Option<&model_tools::library::LibraryTurn>,
    illustrations: Option<IllustrationContext<'_>>,
) -> Result<ToolLoopResult, LlmError> {
    run_conversation_tool_loop_with_versions(
        llm,
        messages,
        specs,
        initial_body,
        first,
        events,
        loop_config,
        strict,
        history,
        components,
        plugins,
        sources,
        read_tools,
        upload,
        inspect,
        browser,
        design,
        continuation,
        emit_reasoning_summary,
        chain,
        domain,
        library,
        illustrations,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_conversation_tool_loop_with_versions(
    llm: &dyn LlmClient,
    mut messages: Vec<ToolMessage>,
    specs: &[ToolSpec],
    initial_body: String,
    first: ToolChatStep,
    events: &UnboundedSender<serde_json::Value>,
    loop_config: ToolLoopConfig,
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
    sources: Option<(&LocalSourceStore, &str, &SearchLimits)>,
    // DD-112: whether the selected model may *read* the sources. The source
    // store itself is supplied regardless, because `insert_image`'s local
    // placement needs it under every model.
    read_tools: bool,
    upload: Option<UploadContext<'_>>,
    inspect: Option<InspectContext<'_>>,
    browser: Option<BrowserContext<'_>>,
    // DET-PAP-157: the design catalog and the current design's name, so
    // `apply_design` can validate strictly and name what it replaces; the
    // current title lets `rename_document` name it too (issue #1443).
    design: Option<(&crate::designs::DesignCatalog, &str, &str)>,
    _continuation: Option<LoopContinuationContext<'_>>,
    emit_reasoning_summary: bool,
    // DET-PAP-020 3d (DD-068 revised): the turn's provider-held chain, present
    // only when the selected entry opted in. Threaded through every loop call;
    // creation, disclosure, and deletion belong to the route.
    mut chain: Option<&mut ChainState>,
    domain: Option<&dyn ConversationDomain>,
    library: Option<&model_tools::library::LibraryTurn>,
    illustrations: Option<IllustrationContext<'_>>,
    versions: Option<VersionContext<'_>>,
) -> Result<ToolLoopResult, LlmError> {
    if let Some(domain) = domain {
        domain.attach_events(events.clone());
    }
    // REQ-PAP-344 / DET-PAP-339 & REQ-PAP-455 / DET-PAP-479: immutable
    // progressive opening catalogue for author-facing conversations only;
    // background summary domains keep their exact read-only `specs` verbatim.
    let authoring_catalogue = domain.is_none_or(|domain| domain.answers_author());
    let progressive_catalogue =
        authoring_catalogue && local_tools::uses_progressive_catalogue(&llm.name());
    if authoring_catalogue {
        local_tools::prepare_messages(&llm.name(), &mut messages);
    }
    let local_catalogue = local_tools::is_local(&llm.name());
    let active_specs = if authoring_catalogue {
        local_tools::opening(&llm.name(), specs)
    } else {
        specs.to_vec()
    };
    let mut discovered_tools = std::collections::HashSet::<String>::new();
    // Work on an annotated copy for the whole turn so element ids stay stable
    // across edits (DET-PAP-020); strip ids for canvas events and the result.
    let mut working = tools::annotate(&initial_body);
    let inherited_locks = sources
        .map(|(store, id, _)| store.inherited_locks(id))
        .unwrap_or_default();
    // Issue #2465 (DET-PAP-054): settle pending upload disclosures as soon as
    // the follow-up model call begins streaming (activity, reasoning summary,
    // or output) rather than holding SENDING until the entire step returns.
    struct PendingUploads {
        has_pending: std::sync::atomic::AtomicBool,
        items: std::sync::Mutex<Vec<(String, crate::model_uploads::UploadDisclosure)>>,
    }
    impl PendingUploads {
        fn new() -> Self {
            Self {
                has_pending: std::sync::atomic::AtomicBool::new(false),
                items: std::sync::Mutex::new(Vec::new()),
            }
        }
        fn push(&self, item: (String, crate::model_uploads::UploadDisclosure)) {
            self.items
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(item);
            self.has_pending
                .store(true, std::sync::atomic::Ordering::Release);
        }
        fn settle(
            &self,
            upload: Option<&UploadContext<'_>>,
            events: &UnboundedSender<serde_json::Value>,
            status: &str,
            detail: Option<&str>,
        ) {
            if !self
                .has_pending
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                return;
            }
            let drained: Vec<_> = self
                .items
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .drain(..)
                .collect();
            let Some(context) = upload else {
                return;
            };
            for (id, mut disclosure) in drained {
                context.sources.uploads().update_disclosure(
                    context.document_id,
                    &id,
                    status,
                    detail.map(str::to_string),
                );
                disclosure.status = status.into();
                if let Some(reason) = detail {
                    disclosure.detail = Some(reason.to_string());
                }
                let _ = events.send(json!({ "type": "model_file_upload", "upload": disclosure }));
            }
        }
    }
    let pending_uploads = PendingUploads::new();
    // DD-127: the model's own streamed text — interim remarks and the final
    // reply — goes onto the turn's event stream as the same `delta` events
    // the whole-document path emits, which the client already renders.
    let delta_events = events.clone();
    let delta_pending = &pending_uploads;
    let delta_upload = upload.as_ref();
    let on_text = move |text: &str| {
        delta_pending.settle(delta_upload, &delta_events, "success", None);
        let _ = delta_events.send(json!({ "type": "delta", "text": text }));
    };
    let summary_events = events.clone();
    let summary_pending = &pending_uploads;
    let summary_upload = upload.as_ref();
    let on_summary = move |text: &str| {
        summary_pending.settle(summary_upload, &summary_events, "success", None);
        if emit_reasoning_summary {
            let _ = summary_events.send(json!({ "type": "reasoning_summary_delta", "text": text }));
        }
    };
    // REQ-PAP-047 / DET-PAP-016 4a2 (issue #1619): what the model is doing
    // inside one long step, shown with that step's running time.
    let activity_events = events.clone();
    let activity_pending = &pending_uploads;
    let activity_upload = upload.as_ref();
    let on_activity = move |activity: crate::llm::ModelActivity| {
        activity_pending.settle(activity_upload, &activity_events, "success", None);
        let _ = activity_events.send(activity.event());
    };
    let streams = crate::llm::ToolStreamSinks {
        output: &on_text,
        reasoning_summary: &on_summary,
        activity: &on_activity,
    };
    // DET-PAP-095: the caller made the opening call, so the account starts
    // from it — dropping it here would understate every turn by one request.
    let mut usage = TurnUsage::default();
    let mut usage_calls = Vec::new();
    emit_request_telemetry(events, &first);
    if !first.local {
        usage.record(first.usage.clone());
        record_usage_call(&mut usage_calls, first.call_id.clone(), first.usage.clone());
    }
    let mut response = first.response;
    let mut last_prompt_tokens = first.usage.as_ref().and_then(|u| u.input);
    let mut last_messages_chars = messages_total_chars(&messages);
    let mut iterations = 0usize;
    let mut write_attempted = false;
    let mut locked_refused = false;
    let mut tool_observations = Vec::new();
    let mut code_mode_runs = Vec::new();
    let mut monitor = ToolLoopMonitor::new(loop_config);
    let advertised_generation = sources
        .map(|(store, id, _)| {
            store
                .list_model_context(id)
                .map(|state| state.generation)
                .unwrap_or(0)
        })
        .unwrap_or(0);
    // DD-122: a design chosen this turn is turn state, committed by the caller.
    let mut design_choice: Option<String> = None;
    // Issue #1443 / DET-PAP-367: a title chosen this turn is turn state too.
    let mut title_choice: Option<String> = None;
    // Issue #1533 / DET-PAP-409 (DD-196): state operations are turn state too,
    // written by the caller after the body against the stored state.
    let mut state_operations: Vec<crate::document_state::StateOperation> = Vec::new();
    // Issue #2372 / REQ-PAP-470 / DET-PAP-494: new-document creation request is
    // turn state too, committed atomically when the turn finishes cleanly.
    let mut created_document_choice: Option<CreatedDocumentRequest> = None;
    // Issue #2380 / REQ-PAP-471 / DET-PAP-495: existing-document source attachment
    // and foreground/background handoff requests are turn state too.
    let mut attached_sources_choice: Option<AttachLibrarySourcesRequest> = None;
    let mut opened_document_choice: Option<OpenDocumentRequest> = None;
    let mut open_document_refused_reason: Option<&'static str> = None;
    // Issue #2431 / REQ-PAP-467 / DET-PAP-491: create_version is deferred
    // until after the turn's body/design/title/state commits succeed.
    let mut create_version_requested = false;
    let mut create_version_unchanged: Option<u64> = None;
    // DET-PAP-162: a model gets two deterministic opportunities to repair a
    // noncompliant finished document. The bound is deliberately independent
    // of the general loop watchdog so a model cannot create an endless cycle.
    let mut state_correction_attempts = 0usize;
    let mut parallel_correction_attempts = 0usize;
    let mut script_runtime_correction_attempts = 0usize;
    let mut report_correction_attempts = 0usize;
    let mut native_call_correction_attempts = 0usize;
    let mut unknown_id_correction_attempts = 0usize;
    let mut last_batch_unknown_id = false;
    // REQ-PAP-414 / DET-PAP-419 (issue #1687): one more request after an
    // empty final answer to a turn that changed nothing.
    let mut empty_answer_attempts = 0usize;
    let mut acted = false;
    loop {
        if let Some(domain) = domain {
            domain.check_live()?;
        }
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] run_tool_loop: iteration {iterations}, response = {response:?}"
            );
        }
        match response {
            ToolChatResponse::Message(text)
                if crate::helpers::report_job_pending(sources.map(|(_, id, _)| id)) =>
            {
                if report_correction_attempts >= 1 {
                    return Err(LlmError::Protocol(
                        "helper finished without submitting a report after one correction".into(),
                    ));
                }
                report_correction_attempts += 1;
                messages.push(ToolMessage::Assistant(text));
                messages.push(ToolMessage::User("Submit your findings or explicit research limitations using submit_report now. A prose answer alone does not deliver your work to the parent. Do not invent missing evidence.".into()));
            }
            ToolChatResponse::Message(text)
                if last_batch_unknown_id && unknown_id_correction_attempts == 0 =>
            {
                // DET-PAP-020 / UT-PAP-639: a failed native id lookup is not
                // evidence that the model's subsequently printed calls ran.
                unknown_id_correction_attempts += 1;
                if chain.is_none() {
                    messages.push(ToolMessage::Assistant(text));
                }
                messages.push(ToolMessage::User(
                    "The last native tool batch failed on an unknown element id. Continue only the original authorized request: obtain actual ids through native get_outline and use native tools for any authorized repair. Printed calls and invented outline results do not execute. If you cannot safely complete the request, explain that honestly; do not perform an operation the original user did not authorize.".into(),
                ));
            }
            ToolChatResponse::Message(text)
                if standalone_tool_text(&text, specs)
                    || standalone_tool_text(&text, &active_specs) =>
            {
                if native_call_correction_attempts >= 1 {
                    let error = LlmError::Protocol(
                        "The model returned tool-call text instead of a native tool call after one correction; the text was not executed.".into(),
                    );
                    let body = tools::strip(&working);
                    let changed = body != initial_body
                        || design_choice.is_some()
                        || title_choice.is_some()
                        || !state_operations.is_empty()
                        || domain.is_some_and(|domain| domain.has_changes());
                    if changed {
                        let _ = events.send(json!({
                            "type": "loop_interrupted", "changed": true, "fact": error.to_string(),
                        }));
                    }
                    return Ok(ToolLoopResult {
                        changes: changes_for(&initial_body, &working),
                        body,
                        reply: if changed {
                            INTERRUPTED_REPLY.into()
                        } else {
                            error.to_string()
                        },
                        write_attempted,
                        locked_refused,
                        watchdog_stopped: false,
                        usage,
                        usage_calls,
                        design: design_choice,
                        title: title_choice,
                        state_operations: state_operations.clone(),
                        created_document: None,
                        attached_sources: None,
                        opened_document: None,
                        open_document_refused_reason: None,
                        create_version_requested: false,
                        create_version_unchanged: None,
                        interrupted: changed,
                        failed: (!changed).then(|| error.to_string()),
                        failed_cause: (!changed).then(|| error.failure_cause().into()),
                        failed_retryable: !changed && error.is_retryable_in_dialog(),
                        tool_observations,
                        code_mode_runs,
                    });
                }
                native_call_correction_attempts += 1;
                if chain.is_none() {
                    messages.push(ToolMessage::Assistant(text));
                }
                messages.push(ToolMessage::User(
                    "Papyrus received text resembling a tool invocation, not a native tool call. That text was not executed. Continue the original user request: if it authorizes an operation, invoke the advertised tool through the native tool-call channel. Do not print XML or code as a substitute. If the user requested an example or no operation, explain that in ordinary prose or a fenced example instead. Do not perform an operation merely because your previous text mentioned it.".into(),
                ));
            }
            ToolChatResponse::Message(text)
                if text.trim().is_empty()
                    && empty_answer_attempts == 0
                    && domain.is_none_or(|domain| domain.answers_author())
                    && !acted
                    && !write_attempted
                    && design_choice.is_none()
                    && title_choice.is_none()
                    && created_document_choice.is_none()
                    && attached_sources_choice.is_none()
                    && opened_document_choice.is_none()
                    && !create_version_requested
                    && create_version_unchanged.is_none()
                    && state_operations.is_empty()
                    && !domain.is_some_and(|domain| domain.has_changes())
                    && tools::strip(&working) == initial_body =>
            {
                // CONFORMANCE: REQ-PAP-414 / UT-PAP-1034
                // COUNTEREXAMPLE: a question ends with an empty reply and
                // nothing for the author to see.
                empty_answer_attempts += 1;
                if chain.is_none() {
                    messages.push(ToolMessage::Assistant(text));
                }
                messages.push(ToolMessage::User(EMPTY_ANSWER_PROMPT.into()));
            }
            ToolChatResponse::Message(text) => {
                let body = tools::strip(&working);
                if body != initial_body {
                    if let Some(finding) = crate::javascript_state::violation(&body) {
                        // CONFORMANCE: REQ-PAP-177 / UT-PAP-205
                        // COUNTEREXAMPLE: Papyrus accepts the model's first
                        // "finished" response around legacy set(snapshot), or
                        // checks each tool separately and blocks a multi-step
                        // repair before the model has attempted to finish.
                        if state_correction_attempts < 2 {
                            state_correction_attempts += 1;
                            if chain.is_none() {
                                messages.push(ToolMessage::Assistant(text));
                            }
                            let remaining = 2 - state_correction_attempts;
                            let attempt_word = if remaining == 1 {
                                "attempt remains"
                            } else {
                                "attempts remain"
                            };
                            messages.push(ToolMessage::User(format!(
                                "Papyrus checked the complete provisional document when you said you were finished and found a JavaScript document-state violation: {finding}. You are not finished. Continue editing this same document with the available tools, repair every such finding, preserve the reader's saved values and the user's requested changes, then give a final answer again. The only allowed state calls are direct papyrus.state.get(), papyrus.state.set(path, value), and papyrus.state.delete(path). Call read_guide(\"interactive-state\") if you need the full rules. {remaining} correction {attempt_word}."
                            )));
                            // The browser treats any tool activity as the boundary
                            // that clears streamed provisional answer text.
                            let _ = events.send(json!({ "type": "tool", "name": "edit_script" }));
                        } else {
                            let _ = events.send(json!({
                                "type": "loop_watchdog",
                                "reason": "state_compliance",
                                "changed": true,
                                "setting": "state_compliance_corrections",
                                "limit": 2,
                                "attempts": state_correction_attempts,
                            }));
                            return Ok(ToolLoopResult {
                                changes: changes_for(&initial_body, &working),
                                body,
                                reply: format!(
                                    "I kept the edits, but Papyrus still found incompatible document-state JavaScript after two automatic correction attempts: {finding}. Switch models and ask the next model to repair the document-state code."
                                ),
                                write_attempted,
                                locked_refused,
                                watchdog_stopped: true,
                                usage,
                                usage_calls,
                                design: design_choice,
                                title: title_choice,
                                state_operations: state_operations.clone(),
                                created_document: None,
                                attached_sources: None,
                                opened_document: None,
                                open_document_refused_reason: None,
                                create_version_requested: false,
                                create_version_unchanged: None,
                                interrupted: false,
                            failed: None,
                            failed_cause: None,
                            failed_retryable: false,
                            tool_observations,
                            code_mode_runs,
                            });
                        }
                    } else if let Some(finding) = crate::parallel_passages::markup_violation(&body)
                    {
                        if parallel_correction_attempts < 2 {
                            parallel_correction_attempts += 1;
                            if chain.is_none() {
                                messages.push(ToolMessage::Assistant(text));
                            }
                            let remaining = 2 - parallel_correction_attempts;
                            let attempt_word = if remaining == 1 {
                                "attempt remains"
                            } else {
                                "attempts remain"
                            };
                            messages.push(ToolMessage::User(format!(
                                "Papyrus checked the complete provisional document when you said you were finished and found a parallel-language markup violation: {finding} Call read_guide(\"parallel-languages\") if needed, repair the language containers and leaf data-papyrus-parallel attributes, then give a final answer again. {remaining} correction {attempt_word}."
                            )));
                            let _ =
                                events.send(json!({ "type": "tool", "name": "replace_element" }));
                        } else {
                            let _ = events.send(json!({
                                "type": "loop_watchdog",
                                "reason": "parallel_language_compliance",
                                "changed": true,
                                "setting": "parallel_compliance_corrections",
                                "limit": 2,
                                "attempts": parallel_correction_attempts,
                            }));
                            return Ok(ToolLoopResult {
                                changes: changes_for(&initial_body, &working),
                                body,
                                reply: format!(
                                    "I kept the edits, but Papyrus still found incomplete parallel-language linking after two automatic correction attempts: {finding}."
                                ),
                                write_attempted,
                                locked_refused,
                                watchdog_stopped: true,
                                usage,
                                usage_calls,
                                design: design_choice,
                                title: title_choice,
                                state_operations: state_operations.clone(),
                                created_document: None,
                                attached_sources: None,
                                opened_document: None,
                                open_document_refused_reason: None,
                                create_version_requested: false,
                                create_version_unchanged: None,
                                interrupted: false,
                                failed: None,
                                failed_cause: None,
                                failed_retryable: false,
                                tool_observations,
                                code_mode_runs,
                            });
                        }
                    } else {
                        // DET-PAP-478 (issue #2115): when a live-canvas turn adds or
                        // modifies executable <script> elements, verify the rendered
                        // frame once before finishing and prompt up to two repairs
                        // on error-level diagnostics.
                        let current_scripts = crate::javascript_state::executable_scripts(&body);
                        let scripts_changed = !current_scripts.is_empty()
                            && current_scripts
                                != crate::javascript_state::executable_scripts(&initial_body);
                        let runtime_failure = if scripts_changed {
                            if let Some(inspect_ctx) = inspect.filter(|ctx| ctx.auto_verify_scripts)
                            {
                                collect_script_diagnostics(inspect_ctx, events)
                                    .await
                                    .filter(crate::canvas_inspect::has_script_errors)
                                    .map(|report| {
                                        crate::canvas_inspect::format_script_diagnostics_summary(
                                            &report,
                                        )
                                    })
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(summary) = runtime_failure {
                            if script_runtime_correction_attempts < 2 {
                                script_runtime_correction_attempts += 1;
                                if chain.is_none() {
                                    messages.push(ToolMessage::Assistant(text));
                                }
                                let remaining = 2 - script_runtime_correction_attempts;
                                let attempt_word = if remaining == 1 {
                                    "attempt remains"
                                } else {
                                    "attempts remain"
                                };
                                messages.push(ToolMessage::User(format!(
                                    "Papyrus verified your edited JavaScript in the live rendered canvas when you said you were finished and found runtime errors:\n{summary}\n\nYou are not finished. Read or inspect if needed, repair every reported JavaScript error using edit_script or the element editing tools while preserving the user's requested content and saved document state, then give a final answer again. {remaining} correction {attempt_word}."
                                )));
                                let _ =
                                    events.send(json!({ "type": "tool", "name": "edit_script" }));
                            } else {
                                let _ = events.send(json!({
                                    "type": "loop_watchdog",
                                    "reason": "script_runtime",
                                    "changed": true,
                                    "setting": "script_runtime_corrections",
                                    "limit": 2,
                                    "attempts": script_runtime_correction_attempts,
                                }));
                                return Ok(ToolLoopResult {
                                    changes: changes_for(&initial_body, &working),
                                    body,
                                    reply: format!(
                                        "I kept the edits, but Papyrus still detected JavaScript runtime errors in the live canvas after two automatic correction attempts:\n{summary}\n\nReview or repair the script before relying on interactive behavior."
                                    ),
                                    write_attempted,
                                    locked_refused,
                                    watchdog_stopped: true,
                                    usage,
                                    usage_calls,
                                    design: design_choice,
                                    title: title_choice,
                                    state_operations: state_operations.clone(),
                                    created_document: None,
                                    attached_sources: None,
                                    opened_document: None,
                                    open_document_refused_reason: None,
                                    create_version_requested: false,
                                    create_version_unchanged: None,
                                    interrupted: false,
                                    failed: None,
                                    failed_cause: None,
                                    failed_retryable: false,
                                    tool_observations,
                                    code_mode_runs,
                                });
                            }
                        } else {
                            return Ok(ToolLoopResult {
                                changes: changes_for(&initial_body, &working),
                                body,
                                reply: text,
                                write_attempted,
                                locked_refused,
                                watchdog_stopped: false,
                                usage,
                                usage_calls,
                                design: design_choice,
                                title: title_choice,
                                state_operations: state_operations.clone(),
                                created_document: created_document_choice,
                                attached_sources: attached_sources_choice,
                                opened_document: opened_document_choice,
                                open_document_refused_reason,
                                create_version_requested,
                                create_version_unchanged,
                                interrupted: false,
                                failed: None,
                                failed_cause: None,
                                failed_retryable: false,
                                tool_observations,
                                code_mode_runs,
                            });
                        }
                    }
                } else {
                    let reply = if text.trim().is_empty() && empty_answer_attempts > 0 {
                        EMPTY_ANSWER_REPLY.to_string()
                    } else {
                        text
                    };
                    return Ok(ToolLoopResult {
                        changes: changes_for(&initial_body, &working),
                        body,
                        reply,
                        write_attempted,
                        locked_refused,
                        watchdog_stopped: false,
                        usage,
                        usage_calls,
                        design: design_choice,
                        title: title_choice,
                        state_operations: state_operations.clone(),
                        created_document: created_document_choice,
                        attached_sources: attached_sources_choice,
                        opened_document: opened_document_choice,
                        open_document_refused_reason,
                        create_version_requested,
                        create_version_unchanged,
                        interrupted: false,
                        failed: None,
                        failed_cause: None,
                        failed_retryable: false,
                        tool_observations,
                        code_mode_runs,
                    });
                }
            }
            ToolChatResponse::Calls(calls) => {
                last_batch_unknown_id = false;
                acted |= calls.iter().any(|call| {
                    matches!(
                        call.name.as_str(),
                        "submit_report" | "assign_helpers" | "plan_work" | "plan_steps"
                    )
                });
                // Record the assistant's tool-call turn before its results so the
                // model can correlate them and doesn't re-issue the same calls.
                messages.push(ToolMessage::AssistantToolCalls(calls.clone()));
                let batch_msg_start = messages.len();
                let mut batch_resolved_names = std::collections::HashMap::<String, String>::new();
                let mut batch_script_ids = std::collections::HashSet::<String>::new();
                for raw_call in &calls {
                    let wire_name = raw_call.name.clone();
                    batch_resolved_names.insert(raw_call.id.clone(), raw_call.name.clone());
                    if let Some(domain) = domain {
                        domain.check_live()?;
                    }
                    if raw_call.name == super::guides::TOOL
                        && active_specs
                            .iter()
                            .any(|spec| spec.name == super::guides::TOOL)
                    {
                        let _ = events.send(json!({ "type": "tool", "name": raw_call.name }));
                        let content = super::guides::dispatch(raw_call, local_catalogue);
                        messages.push(ToolMessage::ToolResult {
                            call_id: raw_call.id.clone(),
                            name: wire_name,
                            content,
                        });
                        continue;
                    }
                    if progressive_catalogue
                        && raw_call.name == local_tools::SEARCH
                        && active_specs
                            .iter()
                            .any(|spec| spec.name == local_tools::SEARCH)
                    {
                        let _ = events.send(json!({ "type": "tool", "name": raw_call.name }));
                        let content = local_tools::discover(raw_call, specs, &mut discovered_tools);
                        messages.push(ToolMessage::ToolResult {
                            call_id: raw_call.id.clone(),
                            name: wire_name,
                            content,
                        });
                        continue;
                    }
                    let unwrapped = if progressive_catalogue
                        && raw_call.name == local_tools::CALL_TOOL
                        && active_specs
                            .iter()
                            .any(|spec| spec.name == local_tools::CALL_TOOL)
                    {
                        match unwrap_call_tool(raw_call, specs) {
                            Ok(inner) => Some(inner),
                            Err(content) => {
                                let _ =
                                    events.send(json!({ "type": "tool", "name": raw_call.name }));
                                messages.push(ToolMessage::ToolResult {
                                    call_id: raw_call.id.clone(),
                                    name: wire_name,
                                    content,
                                });
                                continue;
                            }
                        }
                    } else {
                        None
                    };
                    let call = unwrapped.as_ref().unwrap_or(raw_call);
                    batch_resolved_names.insert(call.id.clone(), call.name.clone());
                    acted |= matches!(
                        call.name.as_str(),
                        "submit_report" | "assign_helpers" | "plan_work" | "plan_steps"
                    );
                    if let Some(domain) = domain {
                        if let Err(message) = domain.authorize_call(call, &working) {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!("error: {message}"),
                            });
                            continue;
                        }
                    }

                    let _ = events.send(json!({ "type": "tool", "name": call.name }));
                    // CONFORMANCE: REQ-PAP-265 / IT-PAP-171
                    // COUNTEREXAMPLE: A complete, locally invalid provider call
                    // reaches built-in/MCP dispatch or becomes a terminal LLM
                    // protocol error before the model can correct it.
                    if progressive_catalogue
                        && unwrapped.is_none()
                        && !active_specs.iter().any(|spec| spec.name == call.name)
                    {
                        if call.name.starts_with("mcp__") && !discovered_tools.contains(&call.name)
                        {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: "error: this tool is not currently advertised; use find_tools with its name or purpose first, then invoke it with call_tool(name, arguments)".into(),
                            });
                            continue;
                        }
                        if !specs.is_empty() && !specs.iter().any(|spec| spec.name == call.name) {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!(
                                    "error: tool '{}' is outside this conversation's tool catalogue",
                                    call.name
                                ),
                            });
                            continue;
                        }
                    }
                    if call.name == super::questions::TOOL {
                        let content = super::questions::dispatch(&call.arguments, events).await;
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content,
                        });
                        continue;
                    }
                    // REQ-PAP-422 / DET-PAP-427 (issue #1702): the plan tool is
                    // answered by the turn's delivery state; recording a plan in
                    // the opening request ends that request, and the chat route
                    // carries the steps out one at a time.
                    if call.name == super::delivery_plan::TOOL {
                        let content = super::delivery_plan::dispatch(&call.arguments, events);
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content,
                        });
                        if super::delivery_plan::opening_recorded() {
                            record_batch_tool_observations(
                                &mut tool_observations,
                                &messages[batch_msg_start..],
                                &batch_resolved_names,
                                &batch_script_ids,
                            );
                            return Ok(ToolLoopResult {
                                changes: changes_for(&initial_body, &working),
                                body: tools::strip(&working),
                                reply: String::new(),
                                write_attempted,
                                locked_refused,
                                watchdog_stopped: false,
                                usage,
                                usage_calls,
                                design: design_choice,
                                title: title_choice,
                                state_operations: state_operations.clone(),
                                created_document: created_document_choice,
                                attached_sources: attached_sources_choice,
                                opened_document: opened_document_choice,
                                open_document_refused_reason,
                                create_version_requested,
                                create_version_unchanged,
                                interrupted: false,
                                failed: None,
                                failed_cause: None,
                                failed_retryable: false,
                                tool_observations,
                                code_mode_runs,
                            });
                        }
                        continue;
                    }
                    if let Some(content) = local_tool_argument_error(call, specs) {
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: content.clone(),
                        });
                        let source_stop = monitor.note_source_outcome(call, false);
                        record_source_call_diagnostic(
                            llm,
                            upload.as_ref(),
                            sources,
                            call,
                            &content,
                            false,
                            source_stop.is_some(),
                            advertised_generation,
                            monitor.source_recovery_attempts(),
                        );
                        if let Some(reason) = source_stop {
                            record_batch_tool_observations(
                                &mut tool_observations,
                                &messages[batch_msg_start..],
                                &batch_resolved_names,
                                &batch_script_ids,
                            );
                            return Ok(ToolLoopResult {
                                title: title_choice.clone(),
                                state_operations: state_operations.clone(),
                                tool_observations,
                                code_mode_runs,
                                ..monitored_exit(
                                    llm,
                                    &working,
                                    &initial_body,
                                    domain.is_some_and(|domain| domain.has_changes())
                                        || !state_operations.is_empty(),
                                    write_attempted,
                                    reason,
                                    loop_config,
                                    Some(call),
                                    Some(&content),
                                    events,
                                    usage,
                                    usage_calls,
                                    design_choice.clone(),
                                )
                                .await
                            });
                        }
                        continue;
                    }
                    // CONFORMANCE: REQ-PAP-240 / UT-PAP-020
                    // COUNTEREXAMPLE: image/design special dispatch changes the
                    // page before the primary-turn decomposition decision.
                    if domain.is_some() && !specs.iter().any(|spec| spec.name == call.name) {
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: format!(
                                "error: tool '{}' is outside this conversation's tool catalogue",
                                call.name
                            ),
                        });
                        continue;
                    }
                    if crate::helpers::several_helpers_turn()
                        && specs.iter().any(|spec| spec.name == "plan_work")
                    {
                        if let Err(message) = crate::helpers::several_helpers_gate(
                            &call.name,
                            crate::helpers::current_split(),
                        ) {
                            write_attempted = true;
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!("error: {message}"),
                            });
                            continue;
                        }
                    }
                    // Issue #814: helpers gather and prepare information. Enforce
                    // helper-role authorization at dispatch by advertised tools
                    // and live-document effect, including plugin side effects.
                    if let Some(message) =
                        super::call_path::helper_role_refusal(specs, plugins, &call.name)
                    {
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: format!("error: {message}"),
                        });
                        continue;
                    }
                    // REQ-PAP-430 / DET-PAP-440 (issue #1756): a script runs in
                    // its helper process; each call it makes comes back through
                    // the bridge, which applies this loop's gates and dispatch.
                    if call.name == crate::script_tool::TOOL
                        && specs.iter().any(|spec| spec.name == call.name)
                    {
                        batch_script_ids.insert(call.id.clone());
                        let mut bridge = super::script_bridge::ScriptBridge {
                            specs,
                            advertised: &active_specs,
                            local: local_catalogue,
                            domain,
                            working: &mut working,
                            initial_body: &initial_body,
                            strict,
                            history,
                            components,
                            plugins,
                            events,
                            read_tools,
                            privacy_shield_active: llm.is_privacy_shielded(),
                            sources,
                            library,
                            calls: 0,
                            write_attempted: false,
                            edits: 0,
                            nested_log: Vec::new(),
                            tool_observations: Vec::new(),
                        };
                        let report = super::script_bridge::run_script_call(call, &mut bridge).await;
                        tool_observations.extend(report.tool_observations);
                        if let Some(run) = report.run {
                            code_mode_runs.push(run);
                        }
                        // DET-PAP-443: a script's edits count as the turn's writes.
                        write_attempted |= bridge.write_attempted;
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: report.tool_text,
                        });
                        continue;
                    }
                    // REQ-PAP-335: shared tool capability and live Settings gate.
                    if model_tools::library::LibraryTurn::handles(&call.name) {
                        let content = match library {
                            Some(library) => Box::pin(library.dispatch(call)).await,
                            None => format!("error: {}", super::call_path::LIBRARY_UNAVAILABLE),
                        };
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content,
                        });
                        continue;
                    }
                    // Content adapters dispatch only their own operations. History,
                    // helper orchestration and every loop policy remain shared.
                    if let Some(domain) = domain.filter(|domain| domain.handles(&call.name)) {
                        let (content, _) = domain.dispatch(call).await?;
                        write_attempted |= domain.is_write(&call.name);
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: content.clone(),
                        });

                        continue;
                    }
                    if call.name == "upload_file" {
                        let Some(context) = upload.as_ref() else {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content:
                                    "error: selected model has no configured file-upload capability"
                                        .into(),
                            });
                            continue;
                        };
                        // DET-PAP-102 / DD-074: classified once, up front, so
                        // every disclosure this branch can emit records whether
                        // bytes would have left the machine.
                        let local_destination = crate::config::local_file_handoff(context.provider);
                        let source_id = match arg_str(call, "source_id") {
                            Ok(value) => value,
                            Err(error) => {
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: format!("error: {error}"),
                                });
                                continue;
                            }
                        };
                        let relative = match arg_str(call, "path") {
                            Ok(value) => value,
                            Err(error) => {
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: format!("error: {error}"),
                                });
                                continue;
                            }
                        };
                        let page_range = match parse_upload_page_range(call) {
                            Ok(range) => range,
                            Err(error) => {
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: format!("error: {error}"),
                                });
                                continue;
                            }
                        };
                        if let Some(refusal) = await_symlink_consent(
                            context.sources,
                            context.document_id,
                            &source_id,
                            &relative,
                            "upload_file",
                            events,
                        )
                        .await
                        {
                            let prompt = upload_prompt(
                                context,
                                &relative,
                                &relative,
                                "unknown",
                                0,
                                String::new(),
                            );
                            let disclosure = context.sources.uploads().append_disclosure(
                                context.document_id,
                                new_disclosure_for(
                                    &prompt,
                                    "denied",
                                    "refused",
                                    Some(refusal.result_text.clone()),
                                    local_destination,
                                ),
                            );
                            let _ = events
                                .send(json!({ "type": "model_file_upload", "upload": disclosure }));
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: refusal.result_text,
                            });
                            continue;
                        }
                        let prepared = match context.sources.prepare_upload(
                            context.document_id,
                            &source_id,
                            &relative,
                            &context.capability.mime_types,
                            false,
                            false,
                        ) {
                            Ok(value) => value,
                            Err(error) => {
                                context.sources.discard_once_symlink_approvals(
                                    context.document_id,
                                    &source_id,
                                );
                                let prompt = upload_prompt(
                                    context,
                                    &relative,
                                    &relative,
                                    "unknown",
                                    0,
                                    String::new(),
                                );
                                let disclosure = context.sources.uploads().append_disclosure(
                                    context.document_id,
                                    new_disclosure_for(
                                        &prompt,
                                        "denied",
                                        "refused",
                                        Some(error.to_string()),
                                        local_destination,
                                    ),
                                );
                                let _ = events.send(
                                    json!({ "type": "model_file_upload", "upload": disclosure }),
                                );
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: format!("error: {error}"),
                                });
                                continue;
                            }
                        };
                        let store = context.sources.uploads();
                        let (decision, scope) = resolve_upload_consent(
                            context,
                            local_destination,
                            &prepared.path,
                            &prepared.name,
                            &prepared.mime_type,
                            prepared.size,
                            events,
                        )
                        .await;
                        let prompt = upload_prompt(
                            context,
                            &prepared.path,
                            &prepared.name,
                            &prepared.mime_type,
                            prepared.size,
                            String::new(),
                        );
                        if decision == UploadConsentDecision::Deny {
                            context
                                .sources
                                .discard_once_symlink_approvals(context.document_id, &source_id);
                            let disclosure = store.append_disclosure(
                                context.document_id,
                                new_disclosure_for(
                                    &prompt,
                                    scope,
                                    "refused",
                                    Some("user declined or upload consent expired".into()),
                                    local_destination,
                                ),
                            );
                            let _ = events
                                .send(json!({ "type": "model_file_upload", "upload": disclosure }));
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: "error: user did not approve this file upload".into(),
                            });
                            continue;
                        }
                        let current = match context.sources.prepare_upload(
                            context.document_id,
                            &source_id,
                            &relative,
                            &context.capability.mime_types,
                            true,
                            true,
                        ) {
                            Ok(value) if same_upload(&prepared, &value) => value,
                            Ok(_) | Err(_) => {
                                let disclosure = store.append_disclosure(
                                    context.document_id,
                                    new_disclosure_for(
                                        &prompt,
                                        scope,
                                        "refused",
                                        Some("file changed before delivery".into()),
                                        local_destination,
                                    ),
                                );
                                let _ = events.send(
                                    json!({ "type": "model_file_upload", "upload": disclosure }),
                                );
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: "error: file changed before transmission; ask again"
                                        .into(),
                                });
                                continue;
                            }
                        };
                        let disclosure = store.append_disclosure(
                            context.document_id,
                            new_disclosure_for(&prompt, scope, "sending", None, local_destination),
                        );
                        let _ = events.send(
                            json!({ "type": "model_file_upload", "upload": disclosure.clone() }),
                        );
                        pending_uploads.push((disclosure.id.clone(), disclosure));
                        messages.push(ToolMessage::FileResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: format!(
                                "approved file '{}' ({}, {} bytes) attached",
                                current.name, current.mime_type, current.size
                            ),
                            file: crate::llm::FileInput {
                                name: current.name,
                                mime_type: current.mime_type,
                                bytes: current.bytes,
                                page_range,
                            },
                        });
                        continue;
                    }
                    if call.name == "view_image" {
                        // REQ-PAP-163 / DET-PAP-147: the one path an image's
                        // bytes may travel — a native image input behind the
                        // same destination-bound consent an upload passes.
                        let image_capable = upload.as_ref().is_some_and(|context| {
                            context
                                .capability
                                .mime_types
                                .iter()
                                .any(|mime| mime.starts_with("image/"))
                        });
                        if !image_capable {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: "error: the selected model cannot look at pictures".into(),
                            });
                            continue;
                        }
                        let context = upload.as_ref().expect("image-capable implies capability");
                        let handle = match arg_str(call, "handle") {
                            Ok(value) => normalize_handle(&value),
                            Err(error) => {
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: format!("error: {error}"),
                                });
                                continue;
                            }
                        };
                        // DD-108/DD-109: resolved against the union of the
                        // pre-turn body and the working copy, like any handle.
                        let map =
                            crate::doc_images::image_map([initial_body.as_str(), working.as_str()]);
                        let Some(uri) = map.get(&handle) else {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!(
                                    "error: {}",
                                    crate::doc_images::UnknownHandle(handle)
                                ),
                            });
                            continue;
                        };
                        let Some((declared, bytes)) = crate::doc_images::decode_data_uri(uri)
                        else {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: "error: this image's embedded data could not be decoded"
                                    .into(),
                            });
                            continue;
                        };
                        // DD-110: the bytes say what the picture is; the
                        // declared type is only a fallback for exotic payloads.
                        let media_type = crate::doc_images::sniff(&bytes)
                            .map(|sniffed| sniffed.media_type().to_string())
                            .unwrap_or(declared);
                        if !context.capability.mime_types.contains(&media_type) {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!(
                                    "error: the selected model does not accept {media_type} images"
                                ),
                            });
                            continue;
                        }
                        let local_destination = crate::config::local_file_handoff(context.provider);
                        let store = context.sources.uploads();
                        let scheme = crate::doc_images::PLACEHOLDER_SCHEME;
                        let display_name = format!("document image {scheme}{handle}");
                        let size = bytes.len() as u64;
                        let (decision, scope) = resolve_upload_consent(
                            context,
                            local_destination,
                            "embedded in this document",
                            &display_name,
                            &media_type,
                            size,
                            events,
                        )
                        .await;
                        let prompt = upload_prompt(
                            context,
                            "embedded in this document",
                            &display_name,
                            &media_type,
                            size,
                            String::new(),
                        );
                        if decision == UploadConsentDecision::Deny {
                            let disclosure = store.append_disclosure(
                                context.document_id,
                                new_disclosure_for(
                                    &prompt,
                                    scope,
                                    "refused",
                                    Some("user declined or upload consent expired".into()),
                                    local_destination,
                                ),
                            );
                            let _ = events
                                .send(json!({ "type": "model_file_upload", "upload": disclosure }));
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: "error: user did not approve sending this image".into(),
                            });
                            continue;
                        }
                        let disclosure = store.append_disclosure(
                            context.document_id,
                            new_disclosure_for(&prompt, scope, "sending", None, local_destination),
                        );
                        let _ = events.send(
                            json!({ "type": "model_file_upload", "upload": disclosure.clone() }),
                        );
                        pending_uploads.push((disclosure.id.clone(), disclosure));
                        messages.push(ToolMessage::FileResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: format!(
                                "document image {scheme}{handle} ({media_type}, {size} bytes) attached"
                            ),
                            file: crate::llm::FileInput {
                                name: display_name,
                                mime_type: media_type,
                                bytes: std::sync::Arc::new(bytes),
                                page_range: None,
                            },
                        });
                        continue;
                    }
                    if call.name == "screenshot_document" {
                        let Some(context) = upload.as_ref() else {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: "error: the selected model cannot view images".into(),
                            });
                            continue;
                        };
                        if !context
                            .capability
                            .mime_types
                            .iter()
                            .any(|mime| mime == "image/png")
                        {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content:
                                    "error: the selected model does not accept image/png images"
                                        .into(),
                            });
                            continue;
                        }
                        let Some(inspect_ctx) = inspect else {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!(
                                    "error: {}",
                                    crate::document_screenshot::ScreenshotError::CanvasUnavailable
                                ),
                            });
                            continue;
                        };
                        let Some(screenshot_store) = inspect_ctx.screenshot else {
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!(
                                    "error: {}",
                                    crate::document_screenshot::ScreenshotError::HostUnavailable
                                ),
                            });
                            continue;
                        };
                        let capture = match run_document_screenshot(
                            call,
                            inspect_ctx,
                            screenshot_store,
                            &working,
                            events,
                        )
                        .await
                        {
                            Ok(capture) => capture,
                            Err(error) => {
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content: format!("error: {error}"),
                                });
                                continue;
                            }
                        };
                        let local_destination = crate::config::local_file_handoff(context.provider);
                        let store = context.sources.uploads();
                        let display_name = "Document screenshot".to_string();
                        let media_type = "image/png".to_string();
                        let size = capture.bytes.len() as u64;
                        let (decision, scope) = resolve_upload_consent(
                            context,
                            local_destination,
                            "live document canvas",
                            &display_name,
                            &media_type,
                            size,
                            events,
                        )
                        .await;
                        let prompt = upload_prompt(
                            context,
                            "live document canvas",
                            &display_name,
                            &media_type,
                            size,
                            String::new(),
                        );
                        if decision == UploadConsentDecision::Deny {
                            let disclosure = store.append_disclosure(
                                context.document_id,
                                new_disclosure_for(
                                    &prompt,
                                    scope,
                                    "refused",
                                    Some("user declined or upload consent expired".into()),
                                    local_destination,
                                ),
                            );
                            let _ = events
                                .send(json!({ "type": "model_file_upload", "upload": disclosure }));
                            messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content:
                                    "error: user did not approve sending this document screenshot"
                                        .into(),
                            });
                            continue;
                        }
                        let disclosure = store.append_disclosure(
                            context.document_id,
                            new_disclosure_for(&prompt, scope, "sending", None, local_destination),
                        );
                        let _ = events.send(
                            json!({ "type": "model_file_upload", "upload": disclosure.clone() }),
                        );
                        pending_uploads.push((disclosure.id.clone(), disclosure));
                        let metadata_json = serde_json::to_string(&capture.metadata())
                            .unwrap_or_else(|_| "document screenshot attached".into());
                        messages.push(ToolMessage::FileResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content: metadata_json,
                            file: crate::llm::FileInput {
                                name: "document-screenshot.png".into(),
                                mime_type: media_type,
                                bytes: capture.bytes,
                                page_range: None,
                            },
                        });
                        continue;
                    }
                    if matches!(call.name.as_str(), "open_website" | "inspect_website") {
                        match run_website_browser(call, browser.as_ref(), events).await {
                            Ok(capture) => messages.push(ToolMessage::FileResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: serde_json::to_string(&json!({
                                    "capture_id": capture.metadata.capture_id,
                                    "final_url": capture.metadata.final_url,
                                    "title": capture.metadata.title,
                                    "viewport_width": capture.metadata.viewport_width,
                                    "viewport_height": capture.metadata.viewport_height,
                                    "document_height": capture.metadata.document_height,
                                    "scroll_y": capture.metadata.scroll_y,
                                    "size": capture.metadata.size,
                                    "insert_image": {
                                        "source_id": capture.metadata.capture_id,
                                        "path": "",
                                    },
                                }))
                                .unwrap_or_else(|_| "website screenshot attached".into()),
                                file: crate::llm::FileInput {
                                    name: format!("website-{}.png", capture.metadata.capture_id),
                                    mime_type: "image/png".into(),
                                    bytes: capture.bytes,
                                    page_range: None,
                                },
                            }),
                            Err(error) => messages.push(ToolMessage::ToolResult {
                                call_id: call.id.clone(),
                                name: wire_name.clone(),
                                content: format!("error: {error}"),
                            }),
                        }
                        continue;
                    }
                    if call.name == "prepare_listening" {
                        let content = model_tools::listening::prepare(specs, events).await;
                        messages.push(ToolMessage::ToolResult {
                            call_id: call.id.clone(),
                            name: wire_name.clone(),
                            content,
                        });
                        continue;
                    }
                    // REQ-PAP-043: an MCP tool (namespaced mcp__server__tool) is
                    // invoked on its server (async); everything else is a built-in
                    // tool dispatched against the working copy.

                    let mut result_text = if let Some(version_result) =
                        dispatch_version_tool(call, versions.as_ref(), local_catalogue)
                    {
                        version_result
                    } else if matches!(call.name.as_str(), "scroll_document" | "inspect_viewport") {
                        // DET-PAP-072: answered by the canvas frame, the only
                        // participant that knows how the document laid out.
                        {
                            let (text, _) = run_inspection(call, inspect, &working, events).await;
                            text
                        }
                    } else if super::call_path::is_source_read(call) {
                        // DET-PAP-441: attached files, folders and referenced
                        // documents, read through the path scripts share.
                        match super::call_path::source_read(read_tools, sources, events, call).await
                        {
                            super::call_path::SourceAnswer::Answered(text) => text,
                            super::call_path::SourceAnswer::Refused(content) => {
                                messages.push(ToolMessage::ToolResult {
                                    call_id: call.id.clone(),
                                    name: wire_name.clone(),
                                    content,
                                });
                                continue;
                            }
                        }
                    } else if local_catalogue && call.name == "get_outline" {
                        // REQ-PAP-414 / DET-PAP-418 (issue #1687): a local
                        // model pages the edited document in smaller parts.
                        outline_part(&working, call, tools::LOCAL_PAGE_BUDGET).result_text
                    } else if call.name == "inspect_style" {
                        match design {
                            Some((catalogue, current_design, _)) => catalogue
                                .inspect(current_design, &call.arguments)
                                .and_then(|value| {
                                    serde_json::to_string(&value).map_err(|error| {
                                        crate::designs::DesignError::InvalidInspection(
                                            error.to_string(),
                                        )
                                    })
                                })
                                .unwrap_or_else(|error| format!("error: {error}")),
                            None => "error: style inspection is unavailable in this context".into(),
                        }
                    } else if call.name == "apply_design" {
                        // DET-PAP-157 (DD-122/DD-123): validate strictly,
                        // refuse honestly, record turn state — never write.
                        write_attempted = true;
                        run_apply_design(
                            call,
                            design.map(|(catalog, current, _)| (catalog, current)),
                            &working,
                            &mut design_choice,
                        )
                    } else if call.name == "rename_document" {
                        // Issue #1443 / DET-PAP-367 (DD-174): validate and
                        // record turn state; the caller writes it after the body.
                        write_attempted = true;
                        run_rename_document(
                            call,
                            design.map(|(_, _, title)| title),
                            &mut title_choice,
                        )
                    } else if call.name == "create_document" {
                        // Issue #2372 / REQ-PAP-470 / DET-PAP-494: validate and
                        // record turn state; the caller creates the document
                        // atomically when the turn finishes cleanly.
                        write_attempted = true;
                        let allowed = domain.is_none()
                            && specs.iter().any(|spec| spec.name == "create_document");
                        let context = allowed
                            .then(|| {
                                design
                                    .zip(versions.as_ref())
                                    .map(|((catalog, _, _), v)| (catalog, v.runtime, v.document_id))
                            })
                            .flatten();
                        run_create_document(call, context, &mut created_document_choice)
                    } else if call.name == "create_version" {
                        // Issue #2431 / REQ-PAP-467 / DET-PAP-491: validate and
                        // record turn state; the caller signs and freezes after
                        // any same-turn edits commit cleanly.
                        write_attempted = true;
                        let allowed = domain.is_none()
                            && specs.iter().any(|spec| spec.name == "create_version");
                        let context = allowed
                            .then(|| versions.as_ref().map(|v| (v.runtime, v.document_id)))
                            .flatten();
                        let has_pending_edits = tools::strip(&working) != initial_body
                            || design_choice.is_some()
                            || title_choice.is_some()
                            || !state_operations.is_empty();
                        run_create_version(
                            call,
                            context,
                            has_pending_edits,
                            &mut create_version_requested,
                            &mut create_version_unchanged,
                        )
                    } else if call.name == "find_library_documents" {
                        // Issue #2380 / REQ-PAP-471 / DET-PAP-495: read-only
                        // active-library document and folder lookup.
                        let allowed = domain.is_none()
                            && specs
                                .iter()
                                .any(|spec| spec.name == "find_library_documents");
                        let context = allowed
                            .then(|| versions.as_ref().map(|v| (v.runtime, v.document_id)))
                            .flatten();
                        run_find_library_documents(call, context)
                    } else if call.name == "attach_library_source" {
                        // Issue #2380 / REQ-PAP-471 / DET-PAP-495: validate and
                        // queue existing library sources for attachment at commit.
                        write_attempted = true;
                        let allowed = domain.is_none()
                            && specs
                                .iter()
                                .any(|spec| spec.name == "attach_library_source");
                        let context = allowed
                            .then(|| versions.as_ref().map(|v| (v.runtime, v.document_id)))
                            .flatten();
                        run_attach_library_source(call, context, &mut attached_sources_choice)
                    } else if call.name == "open_document" {
                        // Issue #2380 / REQ-PAP-471 / DET-PAP-495: validate and
                        // queue existing-document handoff at clean turn completion.
                        write_attempted = true;
                        let allowed = domain.is_none()
                            && specs.iter().any(|spec| spec.name == "open_document");
                        let context = allowed
                            .then(|| versions.as_ref().map(|v| (v.runtime, v.document_id)))
                            .flatten();
                        let tracker = allowed
                            .then(|| versions.as_ref().and_then(|v| v.live_conversations))
                            .flatten();
                        let result =
                            run_open_document(call, context, tracker, &mut opened_document_choice);
                        if result.starts_with("error:") {
                            open_document_refused_reason =
                                if result.contains("already has an active conversation turn") {
                                    Some("busy")
                                } else if result.contains("read-only") {
                                    Some("read_only")
                                } else if result.contains("archived")
                                    || result.contains("not in this library")
                                    || result.contains("not found")
                                {
                                    Some("unavailable")
                                } else {
                                    open_document_refused_reason
                                };
                        } else {
                            open_document_refused_reason = None;
                        }
                        result
                    } else if call.name == "set_document_state" {
                        // Issue #1533 / DET-PAP-409 (DD-196): validate and
                        // record turn state; the caller writes it after the body.
                        write_attempted = true;
                        run_set_document_state(
                            call,
                            design.is_some() && domain.is_none(),
                            &working,
                            &mut state_operations,
                        )
                    } else if call.name == "insert_image" {
                        // DET-PAP-146: a local placement — disclosed read,
                        // no upload consent, applied through the one write
                        // funnel every other edit passes.
                        write_attempted = true;
                        run_insert_image(
                            call,
                            sources,
                            browser.as_ref().map(|context| {
                                (context.store, context.document_id, context.turn_id)
                            }),
                            &mut working,
                            strict,
                            events,
                        )
                        .await
                    } else if call.name == "insert_image_from_url" {
                        write_attempted = true;
                        run_insert_image_from_url_guarded(
                            call,
                            &mut working,
                            strict,
                            &inherited_locks,
                            events,
                        )
                        .await
                    } else if call.name == "generate_illustration" {
                        write_attempted = true;
                        run_generate_illustration_guarded(
                            call,
                            illustrations.as_ref(),
                            &mut working,
                            strict,
                            &inherited_locks,
                            events,
                        )
                        .await
                    } else if call.name == "cut_and_paste" {
                        write_attempted = true;
                        run_cut_and_paste_guarded(
                            call,
                            &mut working,
                            strict,
                            &inherited_locks,
                            events,
                        )
                    } else if call.name == crate::llm::openai::TASK_INTENT_TOOL {
                        // REQ-PAP-247 / DET-PAP-231: this synthetic tool is
                        // advertised only by the OpenAI authoring boundary.
                        // It validates intent and returns orientation from
                        // the same working copy atomically, saving a model
                        // round trip without relaxing either obligation.
                        match crate::llm::openai::validate_task_intent(&call.arguments, specs) {
                            Ok(result) => {
                                let outline = tools::outline(&working);
                                let listing = if outline.is_empty() {
                                    crate::llm::openai::EMPTY_DOCUMENT_OUTLINE.to_string()
                                } else {
                                    // REQ-PAP-162 (issue #1650): the first
                                    // part; get_outline continues it.
                                    tools::outline_page(&outline, None, |_, item| {
                                        let indent = "  ".repeat(item.depth);
                                        format!(
                                            "{indent}{} <{}> {}",
                                            item.id, item.tag, item.preview
                                        )
                                    })
                                    .unwrap_or_default()
                                };
                                format!(
                                    "{result}\n\n{}\n{listing}",
                                    crate::llm::openai::AUTHORITATIVE_OUTLINE_MARKER
                                )
                            }
                            Err(error) => format!("error: {error}"),
                        }
                    } else if plugins.is_mcp_tool(&call.name) {
                        match plugins.call_mcp(&call.name, &call.arguments).await {
                            Ok(result) => result,
                            Err(error) => format!("error: {error}"),
                        }
                    } else {
                        if is_write_tool(&call.name) {
                            write_attempted = true;
                        }
                        // DET-PAP-156 / DET-PAP-443: the write path a
                        // script's edits share.
                        let reference_bodies = super::call_path::reference_bodies(call, sources);
                        // Primary-turn write admission is checked before all
                        // dispatch paths above, including image/design tools.
                        let several_on = crate::helpers::several_helpers_turn()
                            && specs.iter().any(|spec| spec.name == "plan_work");
                        let outcome = if several_on {
                            if (crate::helpers::is_conductor_helper_tool(&call.name)
                                || crate::helpers::is_helper_fill_tool(&call.name))
                                && !specs.iter().any(|spec| spec.name == call.name)
                            {
                                ToolOutcome {
                                    result_text:
                                        "error: Several helpers is not available for this request."
                                            .into(),
                                    new_body: None,
                                }
                            } else if let Some(result) = crate::helpers::dispatch_helper_tool(
                                &call.name,
                                &call.arguments,
                                sources.map(|(_, id, _)| id),
                                &tools::strip(&working),
                            ) {
                                match result {
                                    Ok(text) => ToolOutcome {
                                        result_text: text,
                                        new_body: None,
                                    },
                                    Err(message) => ToolOutcome {
                                        result_text: format!("error: {message}"),
                                        new_body: None,
                                    },
                                }
                            } else {
                                dispatch_with_images(
                                    call,
                                    &working,
                                    &initial_body,
                                    &reference_bodies,
                                    strict,
                                    history,
                                    components,
                                    plugins,
                                )
                            }
                        } else if (crate::helpers::is_conductor_helper_tool(&call.name)
                            || crate::helpers::is_helper_fill_tool(&call.name))
                            && !specs.iter().any(|spec| spec.name == call.name)
                        {
                            ToolOutcome {
                                result_text:
                                    "error: Several helpers is not available for this request."
                                        .into(),
                                new_body: None,
                            }
                        } else if let Some(result) = crate::helpers::dispatch_helper_tool(
                            &call.name,
                            &call.arguments,
                            sources.map(|(_, id, _)| id),
                            &tools::strip(&working),
                        ) {
                            match result {
                                Ok(text) => ToolOutcome {
                                    result_text: text,
                                    new_body: None,
                                },
                                Err(message) => ToolOutcome {
                                    result_text: format!("error: {message}"),
                                    new_body: None,
                                },
                            }
                        } else {
                            dispatch_with_images(
                                call,
                                &working,
                                &initial_body,
                                &reference_bodies,
                                strict,
                                history,
                                components,
                                plugins,
                            )
                        };
                        // REQ-PAP-042: announce which skill was applied.
                        if call.name == "use_skill" && !outcome.result_text.starts_with("error:") {
                            if let Some(name) = call.arguments.get("name").and_then(|v| v.as_str())
                            {
                                let owner = plugins
                                    .skills
                                    .iter()
                                    .find(|skill| skill.name == name)
                                    .map(|skill| skill.owner.as_str());
                                let _ = events
                                    .send(json!({ "type": "skill", "name": name, "owner": owner }));
                            }
                        }
                        super::call_path::commit(outcome, &mut working, &inherited_locks, events)
                    };
                    if let Some((joined, helper_usage, live_body)) = crate::helpers::join_assigned(
                        sources.map(|(_, id, _)| id),
                        &call.name,
                        &result_text,
                    )
                    .await?
                    {
                        usage.merge(helper_usage);
                        if let Some(body) = live_body {
                            match super::call_path::check_inherited_locks(
                                &working,
                                &body,
                                &inherited_locks,
                            ) {
                                Ok(()) => {
                                    result_text = joined;
                                    working = tools::annotate(&body);
                                }
                                Err(err_text) => {
                                    result_text = err_text;
                                }
                            }
                        } else {
                            result_text = joined;
                        }
                    }
                    last_batch_unknown_id |= result_text.starts_with("error: no element has id");
                    locked_refused |=
                        result_text.contains(crate::reader_access::CLONE_LOCKED_REASON);

                    if crate::debug_enabled() {
                        eprintln!(
                            "[papyrus-debug] run_tool_loop: {} -> {result_text}",
                            call.name
                        );
                    }
                    messages.push(ToolMessage::ToolResult {
                        call_id: call.id.clone(),
                        name: wire_name.clone(),
                        content: result_text.clone(),
                    });
                    // REQ-PAP-240 / DET-PAP-227: accepted report submission is terminal;
                    // a needless provider acknowledgement cannot destroy useful work.
                    if call.name == "submit_report"
                        && crate::helpers::report_job_submitted(sources.map(|(_, id, _)| id))
                    {
                        record_batch_tool_observations(
                            &mut tool_observations,
                            &messages[batch_msg_start..],
                            &batch_resolved_names,
                            &batch_script_ids,
                        );
                        return Ok(ToolLoopResult {
                            changes: changes_for(&initial_body, &working),
                            body: tools::strip(&working),
                            reply: String::new(),
                            write_attempted,
                            locked_refused,
                            watchdog_stopped: false,
                            usage,
                            usage_calls,
                            design: design_choice,
                            title: title_choice,
                            state_operations: state_operations.clone(),
                            created_document: None,
                            attached_sources: None,
                            opened_document: None,
                            open_document_refused_reason: None,
                            create_version_requested: false,
                            create_version_unchanged: None,
                            interrupted: false,
                            failed: None,
                            failed_cause: None,
                            failed_retryable: false,
                            tool_observations,
                            code_mode_runs,
                        });
                    }
                    let source_success = !result_text.starts_with("error:");
                    let source_stop = monitor.note_source_outcome(call, source_success);
                    record_source_call_diagnostic(
                        llm,
                        upload.as_ref(),
                        sources,
                        call,
                        &result_text,
                        source_success,
                        source_stop.is_some(),
                        advertised_generation,
                        monitor.source_recovery_attempts(),
                    );
                    if let Some(reason) = source_stop {
                        record_batch_tool_observations(
                            &mut tool_observations,
                            &messages[batch_msg_start..],
                            &batch_resolved_names,
                            &batch_script_ids,
                        );
                        return Ok(ToolLoopResult {
                            title: title_choice.clone(),
                            state_operations: state_operations.clone(),
                            tool_observations,
                            code_mode_runs,
                            ..monitored_exit(
                                llm,
                                &working,
                                &initial_body,
                                domain.is_some_and(|domain| domain.has_changes())
                                    || !state_operations.is_empty(),
                                write_attempted,
                                reason,
                                loop_config,
                                Some(call),
                                Some(&result_text),
                                events,
                                usage,
                                usage_calls,
                                design_choice.clone(),
                            )
                            .await
                        });
                    }
                }
                record_batch_tool_observations(
                    &mut tool_observations,
                    &messages[batch_msg_start..],
                    &batch_resolved_names,
                    &batch_script_ids,
                );
            }
        }
        iterations += 1;
        // DET-PAP-020 3c (issue #2156): bound what the loop resends. When
        // `max_request_chars == 0`, local models with a live `context_window()`
        // elide oldest completed exchanges only once estimated prompt tokens
        // approach the live window, keeping KV-cache prefixes intact. Chained
        // turns and retained Gemini sessions remain exempt (DET-PAP-020 3d).
        if local_catalogue && chain.is_none() && !llm.retains_document_context() {
            let current_chars = messages_total_chars(&messages);
            let budget = effective_request_char_budget(
                loop_config.max_request_chars,
                llm.context_window(),
                last_prompt_tokens,
                current_chars,
                last_messages_chars,
            );
            elide_oldest_exchanges(&mut messages, budget);
        }
        // DET-PAP-020 3d: an opted-in entry steps against the turn's stored
        // chain; everyone else takes the ordinary streamed step.
        let mut sent_chars = messages_total_chars(&messages);
        let mut step = match chain.as_deref_mut() {
            Some(chain) => {
                llm.chat_tools_chained(messages.clone(), &active_specs, chain, streams)
                    .await
            }
            None => {
                llm.chat_tools_stream(messages.clone(), &active_specs, streams)
                    .await
            }
        };
        if let Err(LlmError::ContextOverflow {
            prompt_tokens,
            context_window,
            ..
        }) = &step
        {
            if chain.is_none() && !llm.retains_document_context() {
                let target_chars =
                    overflow_recovery_char_budget(sent_chars, *prompt_tokens, *context_window);
                elide_oldest_exchanges(&mut messages, target_chars);
                let after_chars = messages_total_chars(&messages);
                if after_chars < sent_chars {
                    sent_chars = after_chars;
                    step = llm
                        .chat_tools_stream(messages.clone(), &active_specs, streams)
                        .await;
                }
            }
        }
        match step {
            Ok(next) => {
                last_prompt_tokens = next.usage.as_ref().and_then(|u| u.input);
                last_messages_chars = sent_chars;
                emit_request_telemetry(events, &next);
                pending_uploads.settle(upload.as_ref(), events, "success", None);
                if !next.local {
                    usage.record(next.usage.clone());
                    record_usage_call(&mut usage_calls, next.call_id.clone(), next.usage.clone());
                }
                response = next.response;
            }
            Err(error) => {
                let error_text = error.to_string();
                pending_uploads.settle(upload.as_ref(), events, "failed", Some(&error_text));
                // DET-PAP-020 4a (DD-132): a failed call discards the turn only
                // when the turn has nothing to lose. Once an edit has landed —
                // or a design was chosen — the work is the author's, and it is
                // committed with an honest notice rather than reverted under
                // them. The comparison is the watchdog exit's own.
                if let Some(spent) = error.accounted_usage() {
                    usage.record(Some(spent.clone()));
                    record_usage_call(
                        &mut usage_calls,
                        crate::llm::mint_usage_call_id(),
                        Some(spent.clone()),
                    );
                }
                let body = tools::strip(&working);
                if body == initial_body
                    && design_choice.is_none()
                    && title_choice.is_none()
                    && state_operations.is_empty()
                    && !domain.is_some_and(|domain| domain.has_changes())
                {
                    if usage_calls.iter().any(|(_, spent)| spent.is_some())
                        || error.accounted_usage().is_some()
                    {
                        return Ok(ToolLoopResult {
                            changes: changes_for(&initial_body, &working),
                            body,
                            reply: error.to_string(),
                            write_attempted,
                            locked_refused,
                            watchdog_stopped: false,
                            usage,
                            usage_calls,
                            design: design_choice.clone(),
                            title: title_choice.clone(),
                            state_operations: state_operations.clone(),
                            created_document: None,
                            attached_sources: None,
                            opened_document: None,
                            open_document_refused_reason: None,
                            create_version_requested: false,
                            create_version_unchanged: None,
                            interrupted: false,
                            failed: Some(error.to_string()),
                            failed_cause: Some(error.failure_cause().into()),
                            failed_retryable: error.is_retryable_in_dialog(),
                            tool_observations,
                            code_mode_runs,
                        });
                    }
                    return Err(error);
                }
                if crate::debug_enabled() {
                    eprintln!(
                        "[papyrus-debug] run_tool_loop: step failed after work landed, keeping it: {error}"
                    );
                }
                let _ = events.send(json!({
                    "type": "loop_interrupted",
                    "changed": true,
                    "fact": error.to_string(),
                }));
                return Ok(ToolLoopResult {
                    changes: changes_for(&initial_body, &working),
                    body,
                    reply: INTERRUPTED_REPLY.to_string(),
                    write_attempted,
                    locked_refused,
                    watchdog_stopped: false,
                    usage,
                    usage_calls,
                    design: design_choice.clone(),
                    title: title_choice.clone(),
                    state_operations: state_operations.clone(),
                    created_document: None,
                    attached_sources: None,
                    opened_document: None,
                    open_document_refused_reason: None,
                    create_version_requested: false,
                    create_version_unchanged: None,
                    interrupted: true,
                    failed: None,
                    failed_cause: None,
                    failed_retryable: false,
                    tool_observations,
                    code_mode_runs,
                });
            }
        }
    }
}

fn record_batch_tool_observations(
    out: &mut Vec<crate::document_store::usage::ToolCallObservation>,
    batch_messages: &[ToolMessage],
    resolved_names: &std::collections::HashMap<String, String>,
    script_ids: &std::collections::HashSet<String>,
) {
    for message in batch_messages {
        match message {
            ToolMessage::ToolResult {
                call_id,
                name,
                content,
            } => {
                if script_ids.contains(call_id) {
                    continue;
                }
                let resolved = resolved_names.get(call_id).unwrap_or(name);
                let trimmed = content.trim_start();
                let failed = trimmed.starts_with("error:") || trimmed.starts_with("Error:");
                out.push(crate::document_store::usage::ToolCallObservation {
                    name: resolved.clone(),
                    via_code_mode: false,
                    failed,
                    nested_calls: 0,
                });
            }
            ToolMessage::FileResult { call_id, name, .. } => {
                if script_ids.contains(call_id) {
                    continue;
                }
                let resolved = resolved_names.get(call_id).unwrap_or(name);
                out.push(crate::document_store::usage::ToolCallObservation {
                    name: resolved.clone(),
                    via_code_mode: false,
                    failed: false,
                    nested_calls: 0,
                });
            }
            _ => {}
        }
    }
}

/// Compatibility entry point for turns without a native website-browser
/// handshake. Keeping absence explicit makes the tools fail closed and avoids
/// accidentally widening older callers.
#[allow(clippy::too_many_arguments)]
pub async fn run_tool_loop_with_sources(
    llm: &dyn LlmClient,
    messages: Vec<ToolMessage>,
    specs: &[ToolSpec],
    initial_body: String,
    first: ToolChatStep,
    events: &UnboundedSender<serde_json::Value>,
    loop_config: ToolLoopConfig,
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
    sources: Option<(&LocalSourceStore, &str, &SearchLimits)>,
    read_tools: bool,
    upload: Option<UploadContext<'_>>,
    inspect: Option<InspectContext<'_>>,
    design: Option<(&crate::designs::DesignCatalog, &str, &str)>,
    continuation: Option<LoopContinuationContext<'_>>,
    emit_reasoning_summary: bool,
    chain: Option<&mut ChainState>,
) -> Result<ToolLoopResult, LlmError> {
    run_tool_loop_with_sources_and_browser(
        llm,
        messages,
        specs,
        initial_body,
        first,
        events,
        loop_config,
        strict,
        history,
        components,
        plugins,
        sources,
        read_tools,
        upload,
        inspect,
        None,
        design,
        continuation,
        emit_reasoning_summary,
        chain,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
fn record_source_call_diagnostic(
    llm: &dyn LlmClient,
    upload: Option<&UploadContext<'_>>,
    sources: Option<(&LocalSourceStore, &str, &crate::local_search::SearchLimits)>,
    call: &ToolCall,
    result_text: &str,
    success: bool,
    stopped: bool,
    advertised_generation: u64,
    recovery_attempt: usize,
) {
    if !super::tool_loop::is_source_tool(call) {
        return;
    }
    let attempted = call
        .arguments
        .get("source_id")
        .and_then(|value| value.as_str());
    let active = sources.and_then(|(store, id, _)| store.list_model_context(id).ok());
    let attached = sources.and_then(|(store, id, _)| store.list(id).ok());
    let classified = active
        .as_ref()
        .map(|snapshot| {
            crate::authoring::model_tools::classify_source_id(
                &call.name,
                attempted,
                snapshot,
                attached.as_ref(),
            )
        })
        .unwrap_or(crate::authoring::model_tools::SourceIdMatch {
            class: "unknown",
            source_kind: None,
        });
    let reason = if success {
        "success".to_string()
    } else {
        serde_json::from_str::<serde_json::Value>(result_text.trim_start_matches("error: "))
            .ok()
            .and_then(|value| value["reason"].as_str().map(str::to_string))
            .unwrap_or_else(|| "error".into())
    };
    let outcome = if success {
        "success"
    } else if stopped {
        "stopped"
    } else {
        "retryable"
    };
    super::model_tools::record_source_call_diagnostic(super::model_tools::SourceCallDiagnostic {
        v: 1,
        provider: upload
            .map(|context| context.provider.to_string())
            .unwrap_or_default(),
        model: llm.name(),
        operation: call.name.clone(),
        reason,
        advertised_generation,
        current_generation: attached
            .as_ref()
            .map(|state| state.generation)
            .unwrap_or(advertised_generation),
        source_kind: classified.source_kind,
        id_match: classified.class.to_string(),
        recovery_attempt: recovery_attempt.min(u8::MAX as usize) as u8,
        outcome: outcome.into(),
    });
}

async fn resolve_upload_consent(
    context: &UploadContext<'_>,
    local_destination: bool,
    path: &str,
    name: &str,
    mime_type: &str,
    size: u64,
    events: &tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
) -> (UploadConsentDecision, &'static str) {
    // DET-PAP-102 / DD-074: the consent gate authorizes bytes *leaving the
    // machine*. A dedicated local handoff is not a journey, so nothing is
    // asked — while every source-authority check and durable disclosure stay.
    if local_destination {
        return (
            UploadConsentDecision::File,
            crate::model_uploads::LOCAL_HANDOFF_SCOPE,
        );
    }
    if context.auto_approve_uploads {
        return (
            UploadConsentDecision::File,
            crate::model_uploads::AUTO_APPROVED_SCOPE,
        );
    }
    let fingerprint = context
        .capability
        .fingerprint(context.provider, context.destination);
    let store = context.sources.uploads();
    let decision = match store.preapproved_scope(
        context.document_id,
        context.turn_id,
        context.destination,
        &fingerprint,
    ) {
        Ok(Some(scope)) => scope,
        Ok(None) => {
            let (prompt, receiver) = store.begin_consent(
                context.document_id,
                context.turn_id,
                context.destination,
                &fingerprint,
                path.to_string(),
                name.to_string(),
                mime_type.to_string(),
                size,
                context.model_id.to_string(),
                context.model_label.to_string(),
                context.provider.to_string(),
            );
            let _ = events.send(json!({
                "type": "file_upload_consent_required",
                "request_id": prompt.request_id, "path": prompt.path, "name": prompt.name,
                "mime_type": prompt.mime_type, "size": prompt.size, "model_id": prompt.model_id,
                "model_label": prompt.model_label, "provider": prompt.provider,
            }));
            match tokio::time::timeout(std::time::Duration::from_secs(300), receiver).await {
                Ok(Ok(value)) => value,
                _ => {
                    store.cancel(&prompt.request_id);
                    UploadConsentDecision::Deny
                }
            }
        }
        Err(_) => UploadConsentDecision::Deny,
    };
    (decision, decision.scope())
}

fn upload_prompt(
    context: &UploadContext<'_>,
    path: &str,
    name: &str,
    mime_type: &str,
    size: u64,
    request_id: String,
) -> UploadConsentPrompt {
    UploadConsentPrompt {
        request_id,
        path: path.to_string(),
        name: name.to_string(),
        mime_type: mime_type.to_string(),
        size,
        model_id: context.model_id.to_string(),
        model_label: context.model_label.to_string(),
        provider: context.provider.to_string(),
    }
}

pub(super) fn parse_upload_page_range(
    call: &crate::llm::ToolCall,
) -> Result<Option<crate::llm::PdfPageRange>, String> {
    let parse_bound = |key: &str| -> Result<Option<usize>, String> {
        let Some(value) = call.arguments.get(key) else {
            return Ok(None);
        };
        if value.is_null() {
            return Ok(None);
        }
        let n = value
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&v| v >= 1)
            .ok_or_else(|| format!("{key} must be a positive 1-based integer"))?;
        Ok(Some(n))
    };
    let start_page = parse_bound("start_page")?;
    let end_page = parse_bound("end_page")?;
    if let (Some(start), Some(end)) = (start_page, end_page) {
        if start > end {
            return Err(format!(
                "start_page ({start}) must be less than or equal to end_page ({end})"
            ));
        }
    }
    Ok(if start_page.is_some() || end_page.is_some() {
        Some(crate::llm::PdfPageRange {
            start_page,
            end_page,
        })
    } else {
        None
    })
}

fn same_upload(before: &PreparedUpload, after: &PreparedUpload) -> bool {
    before.path == after.path
        && before.mime_type == after.mime_type
        && before.size == after.size
        && before.modified_ns == after.modified_ns
}
