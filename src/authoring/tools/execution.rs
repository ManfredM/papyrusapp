//! Provider-neutral model-tool argument parsing and execution.

use super::super::*;

// REQ-PAP-020 / DET-PAP-020: transport markup is an argument error, not content.
fn validate_authored_fragment(html: &str) -> Result<(), String> {
    use html5ever::tokenizer::{
        states::RawKind, BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer,
    };
    struct Check(std::cell::Cell<bool>);
    impl TokenSink for Check {
        type Handle = ();
        fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
            if let Token::TagToken(tag) = token {
                let name: &str = &tag.name;
                if name == "tool_call"
                    || name.starts_with("function=")
                    || name.starts_with("parameter=")
                {
                    self.0.set(true);
                }
                if tag.kind == TagKind::StartTag {
                    return match name {
                        "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                        "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                            TokenSinkResult::RawData(RawKind::Rawtext)
                        }
                        "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
                        "plaintext" => TokenSinkResult::Plaintext,
                        _ => TokenSinkResult::Continue,
                    };
                }
            }
            TokenSinkResult::Continue
        }
    }
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let tokenizer = Tokenizer::new(Check(std::cell::Cell::new(false)), Default::default());
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    if tokenizer.sink.0.get() {
        Err("HTML argument contains native tool transport markup. Close each native <parameter=html> with </parameter> before </function> and </tool_call>; pass only the authored HTML fragment, and wait for the tool result before another native call.".into())
    } else {
        Ok(())
    }
}

fn image_arguments(call: &ToolCall) -> Result<(String, Option<(String, String)>), String> {
    let alt = arg_str(call, "alt")?;
    let alt = alt.trim();
    if alt.is_empty() {
        return Err("alt is required — describe what the picture shows".into());
    }
    let id = call
        .arguments
        .get("id")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty());
    let position = call
        .arguments
        .get("position")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let placement = match (id, position) {
        (None, "") => None,
        (None, _) => return Err("position requires an element id from get_outline".into()),
        (Some(_), "") => {
            return Err("id requires a position: before, after, append, or replace".into())
        }
        (Some(id), "before" | "after" | "append" | "replace") => {
            Some((id.to_string(), position.to_string()))
        }
        (Some(_), other) => {
            return Err(format!(
                "position must be one of before, after, append, replace — got '{other}'"
            ))
        }
    };
    Ok((alt.to_string(), placement))
}

#[allow(clippy::too_many_arguments)]
fn insert_prepared_image(
    prepared: crate::doc_images::Prepared,
    alt: &str,
    placement: Option<(String, String)>,
    working: &mut String,
    strict: bool,
    events: &UnboundedSender<serde_json::Value>,
    preserve_uri: Option<&str>,
    inherited_locks: &[crate::reader_access::InheritedLock],
) -> String {
    let fragment = crate::doc_images::img_fragment(&prepared, alt);
    let preserved_occurrences = preserve_uri.map(|uri| working.matches(uri).count());
    let uri_start = fragment.find("data:").expect("fragment embeds a data: URI");
    let uri_end = fragment[uri_start..]
        .find('"')
        .expect("the src attribute closes")
        + uri_start;
    let handle = crate::doc_images::handle_of(&fragment[uri_start..uri_end]);
    let op = match placement {
        None => EditOp::AppendDocument { html: fragment },
        Some((id, position)) => match position.as_str() {
            "before" => EditOp::InsertBefore { id, html: fragment },
            "after" => EditOp::InsertAfter { id, html: fragment },
            "append" => EditOp::AppendChild { id, html: fragment },
            _ => EditOp::ReplaceElement { id, html: fragment },
        },
    };
    match tools::apply(working, &op, strict) {
        Ok(new_body) => {
            if let Err(err_text) =
                super::super::call_path::check_inherited_locks(working, &new_body, inherited_locks)
            {
                return err_text;
            }
            if preserve_uri
                .zip(preserved_occurrences)
                .is_some_and(|(uri, count)| new_body.matches(uri).count() < count)
            {
                return "error: the target would remove the source image; choose a different target"
                    .into();
            }
            *working = new_body;
            let _ = events.send(json!({ "type": "canvas", "body_html": tools::strip(working) }));
            let reduction = if prepared.reduced_to_still {
                " — the animation exceeded the size bound, so its first frame was embedded as a still picture"
            } else {
                ""
            };
            let dimensions = if prepared.width == 0 || prepared.height == 0 {
                "dimensions unknown".to_string()
            } else {
                format!("{}x{}", prepared.width, prepared.height)
            };
            format!(
                "ok: inserted image {}{} ({}, {dimensions}, {} bytes){reduction}",
                crate::doc_images::PLACEHOLDER_SCHEME,
                handle,
                prepared.media_type,
                prepared.bytes.len()
            )
        }
        Err(error) => format!("error: {error}"),
    }
}

/// Result of dispatching one tool call (DET-PAP-020).
pub struct ToolOutcome {
    pub result_text: String,
    pub new_body: Option<String>,
}

pub(crate) fn arg_str(call: &ToolCall, key: &str) -> Result<String, String> {
    call.arguments
        .get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("missing string argument '{key}'"))
}

fn script_replacements(call: &ToolCall) -> Result<Vec<tools::ScriptReplacement>, String> {
    let arguments = call
        .arguments
        .as_object()
        .ok_or_else(|| "edit_script arguments must be an object".to_string())?;
    if arguments.len() != 2 || !arguments.contains_key("id") || !arguments.contains_key("edits") {
        return Err("edit_script accepts exactly 'id' and 'edits'".into());
    }
    let edits = arguments["edits"]
        .as_array()
        .ok_or_else(|| "argument 'edits' must be an array".to_string())?;
    if edits.is_empty() || edits.len() > tools::MAX_SCRIPT_REPLACEMENTS {
        return Err(format!(
            "argument 'edits' must contain 1 to {} replacements",
            tools::MAX_SCRIPT_REPLACEMENTS
        ));
    }
    edits
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let edit = value
                .as_object()
                .ok_or_else(|| format!("edits[{index}] must be an object"))?;
            if edit.len() != 2 || !edit.contains_key("old_code") || !edit.contains_key("new_code") {
                return Err(format!(
                    "edits[{index}] accepts exactly 'old_code' and 'new_code'"
                ));
            }
            let old_code = edit["old_code"]
                .as_str()
                .ok_or_else(|| format!("edits[{index}].old_code must be a string"))?;
            let new_code = edit["new_code"]
                .as_str()
                .ok_or_else(|| format!("edits[{index}].new_code must be a string"))?;
            Ok(tools::ScriptReplacement {
                old_code: old_code.to_string(),
                new_code: new_code.to_string(),
            })
        })
        .collect()
}

/// A model may hand back a bare handle, the full `papyrus-image:` token, or
/// the token with its metadata tail — all name the same image (DET-PAP-147).
pub(crate) fn normalize_handle(value: &str) -> String {
    crate::illustrations::normalize_handle(value)
}

/// DET-PAP-157: whether the body carries a design component — a `pap-`-prefixed
/// token in a `class` attribute, rather than the characters appearing anywhere.
fn carries_design_components(body: &str) -> bool {
    use lol_html::html_content::Element;
    use lol_html::{element, rewrite_str, RewriteStrSettings};
    let found = std::cell::RefCell::new(false);
    let _ = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[class]",
            |el: &mut Element| {
                if el
                    .get_attribute("class")
                    .is_some_and(|value| value.split_whitespace().any(|c| c.starts_with("pap-")))
                {
                    *found.borrow_mut() = true;
                }
                Ok(())
            }
        )),
    );
    found.into_inner()
}

/// DET-PAP-157: the `apply_design` arm — strict validation against the real
/// catalog, the DD-123 refusal on a self-styled document decided by the same
/// predicate the renderer layers by, the honest style-only warning, and a
/// recorded choice that touches nothing until the turn commits (DD-122).
pub(crate) fn run_apply_design(
    call: &ToolCall,
    design: Option<(&crate::designs::DesignCatalog, &str)>,
    working: &str,
    design_choice: &mut Option<String>,
) -> String {
    let Some((catalog, current_design)) = design else {
        return "error: design changes are unavailable in this context".into();
    };
    let name = match arg_str(call, "design") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    if catalog.css(&name).is_err() {
        // Strictness preserved (REQ-PAP-172): no fallback, and the refusal
        // teaches the model what exists instead of leaving it to guess.
        let available = catalog
            .list()
            .iter()
            .map(|design| design.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        return format!("error: no design is named '{name}' — available designs: {available}");
    }
    if crate::store::is_self_styled(working) {
        return "error: this document carries its own imported styling, which deliberately wins over any design — applying one would change nothing the user can see. Say so plainly; removing or replacing that styling is a separate edit the user must ask for.".into();
    }
    let style_only = catalog
        .components(&name)
        .map(|components| components.is_empty())
        .unwrap_or(true);
    // DET-PAP-157 (issue #325): matched as a class, not as a substring — the
    // warning is about styled *elements*, so prose that merely mentions
    // `pap-` must not raise an advisory about elements the document lacks.
    let warning = if style_only && carries_design_components(working) {
        format!(
            " NOTE: '{name}' defines no components, so this document's pap-* styled elements (callouts, figures, checklists, ...) will keep their markup but stop being styled — tell the user this before treating the change as done."
        )
    } else {
        String::new()
    };
    *design_choice = Some(name.clone());
    format!(
        "ok: this document's design becomes '{name}' when this turn completes; it was '{current_design}', and applying that back undoes the change.{warning}"
    )
}

/// Issue #1443 / DET-PAP-367 (DD-174): validate a chat rename and record it
/// as turn state. Nothing is written here; the dialog commit writes the
/// title after the body, guarded on the title the turn started from.
pub(crate) fn run_rename_document(
    call: &ToolCall,
    current_title: Option<&str>,
    title_choice: &mut Option<String>,
) -> String {
    let Some(current) = current_title else {
        return "error: renaming is unavailable in this context".into();
    };
    let requested = match arg_str(call, "title") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    let title = match crate::store::chat_title(&requested) {
        Ok(title) => title,
        Err(reason) => return format!("error: {reason}"),
    };
    let previous = title_choice.as_deref().unwrap_or(current);
    if title == previous {
        return format!("ok: the document is already called '{title}'; nothing changes.");
    }
    *title_choice = (title != current).then(|| title.clone());
    format!(
        "ok: this document will be called '{title}' when this turn completes; it was '{current}'."
    )
}

/// Issue #2431 / REQ-PAP-467 / DET-PAP-491: validate `create_version` and
/// record turn state. Never writes to disk or the ledger mid-turn; the HTTP
/// turn boundary signs and freezes after same-turn edits commit.
pub(crate) fn run_create_version(
    call: &ToolCall,
    context: Option<(&crate::identities::IdentityRuntime, &str)>,
    has_pending_edits: bool,
    requested: &mut bool,
    unchanged: &mut Option<u64>,
) -> String {
    let Some((runtime, document_id)) = context else {
        return "error: creating a version is unavailable in this context".into();
    };
    let Some(object) = call.arguments.as_object() else {
        return "error: arguments must be a JSON object".into();
    };
    if !object.is_empty() {
        return "error: create_version does not accept any arguments".into();
    }
    let meta = match runtime.store.read_meta(document_id) {
        Ok(meta) => meta,
        Err(err) => return format!("error: {err}"),
    };
    if meta.immutable {
        return "error: received or read-only documents cannot create new versions".into();
    }
    let timeline = match crate::document_versions::timeline_for_document(runtime, document_id) {
        Ok(timeline) => timeline,
        Err(err) => return format!("error: {err}"),
    };
    if !has_pending_edits && !timeline.working_draft_modified {
        if let Some(latest_v) = timeline.latest_version {
            if timeline.versions.last().is_some_and(|v| {
                v.artifact_status == crate::document_versions::ArtifactStatus::Intact
            }) {
                *requested = false;
                *unchanged = Some(latest_v);
                return format!(
                    "ok: this document already matches Version {latest_v} with no unpublished changes; no new version will be created."
                );
            }
        }
    }
    let next_v = timeline
        .latest_version
        .map(|v| v + 1)
        .unwrap_or_else(|| crate::handover::version_floor(&meta.handovers).unwrap_or(0));
    *requested = true;
    *unchanged = None;
    if has_pending_edits {
        format!("ok: Version {next_v} will be created after this turn's edits are saved.")
    } else {
        format!("ok: Version {next_v} will be created when this turn completes.")
    }
}

/// Issue #2372 / REQ-PAP-470 / DET-PAP-494: validated request to create a new
/// document in the active identity and hand off a starting prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedDocumentRequest {
    pub title: String,
    pub prompt: String,
    pub design: Option<String>,
    pub folder_id: Option<String>,
    pub attach_current_document: bool,
    pub source_document_ids: Vec<String>,
    pub source_folder_ids: Vec<String>,
}

/// Issue #2372 / REQ-PAP-470 / DET-PAP-494: validate `create_document`
/// arguments and record turn state. Nothing is written to disk here; the HTTP
/// turn boundary creates and attaches sources atomically when the turn finishes.
pub(crate) fn run_create_document(
    call: &ToolCall,
    context: Option<(
        &crate::designs::DesignCatalog,
        &crate::identities::IdentityRuntime,
        &str,
    )>,
    choice: &mut Option<CreatedDocumentRequest>,
) -> String {
    let Some((catalog, runtime, current_doc_id)) = context else {
        return "error: creating a new document is unavailable in this context".into();
    };
    let Some(object) = call.arguments.as_object() else {
        return "error: arguments must be a JSON object".into();
    };
    const ALLOWED: [&str; 7] = [
        "title",
        "prompt",
        "design",
        "folder_id",
        "attach_current_document",
        "source_document_ids",
        "source_folder_ids",
    ];
    for key in object.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return format!("error: unknown argument '{key}'");
        }
    }
    let requested_title = match arg_str(call, "title") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    let title = match crate::store::chat_title(&requested_title) {
        Ok(title) => title,
        Err(reason) => return format!("error: {reason}"),
    };
    let raw_prompt = match arg_str(call, "prompt") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    let prompt = raw_prompt.trim().to_string();
    if prompt.is_empty() || prompt.contains('\0') {
        return "error: prompt must be non-empty text without NUL bytes".into();
    }
    // Treat None and Value::Null identically as omitted (OpenAI strict mode).
    let design = match optional_nonempty_str_arg(object, "design") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    if let Some(ref key) = design {
        if catalog.css(key).is_err() {
            let entries = catalog.list();
            let known: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
            return format!(
                "error: unknown design '{key}'; available designs: {}",
                known.join(", ")
            );
        }
    }
    let folder_id = match optional_nonempty_str_arg(object, "folder_id") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    if let Some(ref fid) = folder_id {
        match runtime.folders.folder(fid) {
            Ok(Some(_)) => {}
            Ok(None) => return format!("error: folder '{fid}' is not in this library"),
            Err(error) => return format!("error: {error}"),
        }
    }
    let attach_current_document = match optional_bool_arg(object, "attach_current_document") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    if attach_current_document {
        match runtime.store.read_meta(current_doc_id) {
            Ok(meta) if !meta.archived => {}
            Ok(_) => return "error: an archived document cannot be attached as a source".into(),
            Err(error) => return format!("error: {error}"),
        }
    }
    let source_document_ids = match dedup_string_list_arg(object, "source_document_ids") {
        Ok(ids) => ids,
        Err(message) => return format!("error: {message}"),
    };
    if let Err(message) = validate_source_document_ids(runtime, &source_document_ids, None) {
        return format!("error: {message}");
    }
    let source_folder_ids = match dedup_string_list_arg(object, "source_folder_ids") {
        Ok(ids) => ids,
        Err(message) => return format!("error: {message}"),
    };
    if let Err(message) = validate_source_folder_ids(runtime, &source_folder_ids) {
        return format!("error: {message}");
    }
    let total_sources = usize::from(attach_current_document)
        + source_document_ids
            .iter()
            .filter(|id| !attach_current_document || id.as_str() != current_doc_id)
            .count()
        + source_folder_ids.len();
    *choice = Some(CreatedDocumentRequest {
        title: title.clone(),
        prompt,
        design: design.clone(),
        folder_id: folder_id.clone(),
        attach_current_document,
        source_document_ids,
        source_folder_ids,
    });
    let mut notes = Vec::new();
    if let Some(design) = design {
        notes.push(format!("design '{design}'"));
    }
    if folder_id.is_some() {
        notes.push("placed in requested folder".into());
    }
    if total_sources > 0 {
        notes.push(format!(
            "{total_sources} context {}",
            if total_sources == 1 {
                "source"
            } else {
                "sources"
            }
        ));
    }
    if notes.is_empty() {
        format!("ok: a new document titled '{title}' will be created when this turn completes and its conversation will start with the provided prompt.")
    } else {
        format!(
            "ok: a new document titled '{title}' ({}) will be created when this turn completes and its conversation will start with the provided prompt.",
            notes.join(", ")
        )
    }
}

/// Treat `None` and `Some(Value::Null)` identically as omitted (OpenAI strict mode).
fn optional_nonempty_str_arg(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, String> {
    match object.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else if trimmed.contains('\0') {
                Err(format!("{key} must not contain NUL bytes"))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(_) => Err(format!("{key} must be a string or null")),
    }
}

fn optional_bool_arg(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<bool, String> {
    match object.get(key) {
        None | Some(serde_json::Value::Null) => Ok(false),
        Some(serde_json::Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{key} must be a boolean or null")),
    }
}

fn dedup_string_list_arg(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Vec<String>, String> {
    match object.get(key) {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(serde_json::Value::Array(items)) => {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(raw) = item.as_str() else {
                    return Err(format!("{key} entries must be strings"));
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.contains('\0') {
                    return Err(format!("{key} entries must be non-empty strings"));
                }
                if seen.insert(trimmed.to_string()) {
                    out.push(trimmed.to_string());
                }
            }
            Ok(out)
        }
        Some(_) => Err(format!("{key} must be an array of strings or null")),
    }
}

fn validate_source_document_ids(
    runtime: &crate::identities::IdentityRuntime,
    ids: &[String],
    disallow_self_id: Option<&str>,
) -> Result<(), String> {
    for doc_id in ids {
        if disallow_self_id.is_some_and(|id| id == doc_id.as_str()) {
            return Err("cannot attach a document as a source of itself".into());
        }
        if !crate::store::valid_id(doc_id) {
            return Err(format!("document '{doc_id}' is not in this library"));
        }
        match runtime.store.read_meta(doc_id) {
            Ok(meta) if !meta.archived => {}
            Ok(_) => return Err(format!("archived document '{doc_id}' cannot be attached")),
            Err(_) => return Err(format!("document '{doc_id}' is not in this library")),
        }
    }
    Ok(())
}

fn validate_source_folder_ids(
    runtime: &crate::identities::IdentityRuntime,
    ids: &[String],
) -> Result<(), String> {
    for fid in ids {
        match runtime.folders.folder(fid) {
            Ok(Some(_)) => {}
            Ok(None) => return Err(format!("folder '{fid}' is not in this library")),
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn compute_folder_path(
    folder_id: &str,
    folder_map: &std::collections::HashMap<String, crate::library_folders::FolderRecord>,
) -> Option<String> {
    let mut parts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor = Some(folder_id);
    while let Some(id) = cursor {
        if !seen.insert(id.to_string()) {
            break;
        }
        let rec = folder_map.get(id)?;
        parts.push(rec.name.clone());
        cursor = rec.parent_id.as_deref();
    }
    parts.reverse();
    Some(parts.join(" / "))
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: validated request to attach
/// existing library documents and folders to the current document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachLibrarySourcesRequest {
    pub source_document_ids: Vec<String>,
    pub source_folder_ids: Vec<String>,
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: presentation mode for opening or
/// delegating work to an existing library document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenDocumentMode {
    Open,
    Background,
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: validated request to open or
/// delegate work to an existing document in the active library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDocumentRequest {
    pub document_id: String,
    pub title: String,
    pub prompt: Option<String>,
    pub mode: OpenDocumentMode,
    pub attach_current_document: bool,
    pub source_document_ids: Vec<String>,
    pub source_folder_ids: Vec<String>,
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: read-only lookup of documents and
/// folders in the active identity's library (no artificial result cap).
pub(crate) fn run_find_library_documents(
    call: &ToolCall,
    context: Option<(&crate::identities::IdentityRuntime, &str)>,
) -> String {
    let Some((runtime, current_doc_id)) = context else {
        return "error: library document lookup is unavailable in this context".into();
    };
    let Some(object) = call.arguments.as_object() else {
        return "error: arguments must be a JSON object".into();
    };
    const ALLOWED: [&str; 3] = ["query", "folder_id", "include_archived"];
    for key in object.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return format!("error: unknown argument '{key}'");
        }
    }
    let query = match optional_nonempty_str_arg(object, "query") {
        Ok(value) => value.map(|s| s.to_lowercase()),
        Err(message) => return format!("error: {message}"),
    };
    let folder_filter = match optional_nonempty_str_arg(object, "folder_id") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    let include_archived = match optional_bool_arg(object, "include_archived") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    if let Some(ref fid) = folder_filter {
        if fid != "root" {
            match runtime.folders.folder(fid) {
                Ok(Some(_)) => {}
                Ok(None) => return format!("error: folder '{fid}' is not in this library"),
                Err(error) => return format!("error: {error}"),
            }
        }
    }
    let folders = match runtime.folders.folders() {
        Ok(folders) => folders,
        Err(error) => return format!("error: {error}"),
    };
    let folder_map: std::collections::HashMap<String, crate::library_folders::FolderRecord> =
        folders
            .iter()
            .map(|folder| (folder.id.clone(), folder.clone()))
            .collect();
    let folder_paths: std::collections::HashMap<String, String> = folders
        .iter()
        .filter_map(|folder| {
            compute_folder_path(&folder.id, &folder_map).map(|path| (folder.id.clone(), path))
        })
        .collect();
    let mut metas = match runtime.store.list() {
        Ok(metas) => metas,
        Err(error) => return format!("error: {error}"),
    };
    metas.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.id.cmp(&b.id))
    });
    let doc_folders = match runtime
        .folders
        .folders_for(metas.iter().map(|meta| meta.id.as_str()))
    {
        Ok(map) => map,
        Err(error) => return format!("error: {error}"),
    };
    let mut folder_entries = Vec::new();
    for folder in &folders {
        let path = folder_paths
            .get(&folder.id)
            .cloned()
            .unwrap_or_else(|| folder.name.clone());
        if let Some(ref q) = query {
            if !path.to_lowercase().contains(q) && !folder.name.to_lowercase().contains(q) {
                continue;
            }
        }
        folder_entries.push(serde_json::json!({
            "folder_id": folder.id,
            "name": folder.name,
            "parent_id": folder.parent_id,
            "path": path,
        }));
    }
    folder_entries.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let mut document_entries = Vec::new();
    for meta in metas {
        if !include_archived && meta.archived {
            continue;
        }
        let assigned_folder_id = doc_folders.get(&meta.id).cloned().flatten();
        if let Some(ref fid) = folder_filter {
            if fid == "root" {
                if assigned_folder_id.is_some() {
                    continue;
                }
            } else if assigned_folder_id.as_deref() != Some(fid.as_str()) {
                continue;
            }
        }
        let folder_path = assigned_folder_id
            .as_deref()
            .and_then(|fid| folder_paths.get(fid))
            .cloned()
            .unwrap_or_else(|| "Library".to_string());
        if let Some(ref q) = query {
            let title_hit = meta.title.to_lowercase().contains(q);
            let folder_hit = folder_path.to_lowercase().contains(q);
            if !title_hit && !folder_hit {
                continue;
            }
        }
        let read_only_reason = if meta.archived {
            Some("archived")
        } else if meta.immutable {
            Some("received_read_only")
        } else if meta.waiting_drop.is_some() {
            Some("waiting_for_drop")
        } else {
            None
        };
        document_entries.push(serde_json::json!({
            "document_id": meta.id,
            "title": meta.title,
            "folder_id": assigned_folder_id,
            "folder_path": folder_path,
            "archived": meta.archived,
            "editable": read_only_reason.is_none(),
            "read_only_reason": read_only_reason,
            "is_current": meta.id == current_doc_id,
        }));
    }
    serde_json::json!({
        "current_document_id": current_doc_id,
        "folders": folder_entries,
        "documents": document_entries,
    })
    .to_string()
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: validate `attach_library_source`
/// arguments and record turn state without writing to disk mid-turn.
pub(crate) fn run_attach_library_source(
    call: &ToolCall,
    context: Option<(&crate::identities::IdentityRuntime, &str)>,
    pending: &mut Option<AttachLibrarySourcesRequest>,
) -> String {
    let Some((runtime, current_doc_id)) = context else {
        return "error: attaching library sources is unavailable in this context".into();
    };
    let Some(object) = call.arguments.as_object() else {
        return "error: arguments must be a JSON object".into();
    };
    const ALLOWED: [&str; 2] = ["source_document_ids", "source_folder_ids"];
    for key in object.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return format!("error: unknown argument '{key}'");
        }
    }
    let doc_ids = match dedup_string_list_arg(object, "source_document_ids") {
        Ok(ids) => ids,
        Err(message) => return format!("error: {message}"),
    };
    let folder_ids = match dedup_string_list_arg(object, "source_folder_ids") {
        Ok(ids) => ids,
        Err(message) => return format!("error: {message}"),
    };
    if doc_ids.is_empty() && folder_ids.is_empty() {
        return "error: specify at least one document_id or folder_id to attach".into();
    }
    if let Err(message) = validate_source_document_ids(runtime, &doc_ids, Some(current_doc_id)) {
        return format!("error: {message}");
    }
    if let Err(message) = validate_source_folder_ids(runtime, &folder_ids) {
        return format!("error: {message}");
    }
    let mut merged = pending.clone().unwrap_or(AttachLibrarySourcesRequest {
        source_document_ids: Vec::new(),
        source_folder_ids: Vec::new(),
    });
    for id in &doc_ids {
        if !merged.source_document_ids.contains(id) {
            merged.source_document_ids.push(id.clone());
        }
    }
    for id in &folder_ids {
        if !merged.source_folder_ids.contains(id) {
            merged.source_folder_ids.push(id.clone());
        }
    }
    *pending = Some(merged);
    format!(
        "ok: queued {} document(s) and {} folder(s) to attach to this document's In context sources when this turn completes.",
        doc_ids.len(),
        folder_ids.len()
    )
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: validate `open_document`
/// arguments and record turn state without writing to disk mid-turn.
pub(crate) fn run_open_document(
    call: &ToolCall,
    context: Option<(&crate::identities::IdentityRuntime, &str)>,
    live_conversations: Option<&crate::conversation_live::LiveConversationTracker>,
    pending: &mut Option<OpenDocumentRequest>,
) -> String {
    let Some((runtime, current_doc_id)) = context else {
        return "error: opening another document is unavailable in this context".into();
    };
    let Some(object) = call.arguments.as_object() else {
        return "error: arguments must be a JSON object".into();
    };
    const ALLOWED: [&str; 6] = [
        "document_id",
        "prompt",
        "mode",
        "attach_current_document",
        "source_document_ids",
        "source_folder_ids",
    ];
    for key in object.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return format!("error: unknown argument '{key}'");
        }
    }
    let raw_target_id = match arg_str(call, "document_id") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    let document_id = raw_target_id.trim().to_string();
    if document_id.is_empty() || document_id.contains('\0') || !crate::store::valid_id(&document_id)
    {
        return format!("error: document '{document_id}' is not in this library");
    }
    if document_id == current_doc_id {
        return "error: document_id names the currently open document".into();
    }
    let target_meta = match runtime.store.read_meta(&document_id) {
        Ok(meta) => meta,
        Err(_) => return format!("error: document '{document_id}' is not in this library"),
    };
    if target_meta.archived {
        return format!(
            "error: archived document '{}' cannot be opened from chat",
            target_meta.title
        );
    }
    let mode = match optional_nonempty_str_arg(object, "mode") {
        Ok(None) => OpenDocumentMode::Open,
        Ok(Some(value)) => match value.as_str() {
            "open" => OpenDocumentMode::Open,
            "background" => OpenDocumentMode::Background,
            _ => return "error: mode must be 'open' or 'background'".into(),
        },
        Err(message) => return format!("error: {message}"),
    };
    let prompt = match object.get("prompt") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(raw)) => {
            if raw.contains('\0') {
                return "error: prompt must not contain NUL bytes".into();
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return "error: prompt must be a string or null".into(),
    };
    if mode == OpenDocumentMode::Background && prompt.is_none() {
        return "error: background mode requires a non-empty prompt".into();
    }
    if prompt.is_some() {
        if target_meta.immutable || target_meta.waiting_drop.is_some() {
            return format!(
                "error: '{}' is read-only and cannot accept a chat prompt",
                target_meta.title
            );
        }
        if live_conversations
            .is_some_and(|tracker| tracker.is_active(&runtime.fingerprint, &document_id))
        {
            return format!(
                "error: '{}' already has an active conversation turn; wait until it finishes before sending another prompt",
                target_meta.title
            );
        }
    }
    let attach_current_document = match optional_bool_arg(object, "attach_current_document") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    if attach_current_document {
        match runtime.store.read_meta(current_doc_id) {
            Ok(meta) if !meta.archived => {}
            Ok(_) => return "error: an archived document cannot be attached as a source".into(),
            Err(error) => return format!("error: {error}"),
        }
    }
    let source_document_ids = match dedup_string_list_arg(object, "source_document_ids") {
        Ok(ids) => ids,
        Err(message) => return format!("error: {message}"),
    };
    if let Err(message) =
        validate_source_document_ids(runtime, &source_document_ids, Some(&document_id))
    {
        return format!("error: {message}");
    }
    let source_folder_ids = match dedup_string_list_arg(object, "source_folder_ids") {
        Ok(ids) => ids,
        Err(message) => return format!("error: {message}"),
    };
    if let Err(message) = validate_source_folder_ids(runtime, &source_folder_ids) {
        return format!("error: {message}");
    }
    let title = target_meta.title.clone();
    *pending = Some(OpenDocumentRequest {
        document_id,
        title: title.clone(),
        prompt: prompt.clone(),
        mode,
        attach_current_document,
        source_document_ids,
        source_folder_ids,
    });
    match (mode, prompt.is_some()) {
        (OpenDocumentMode::Background, _) => format!(
            "ok: '{title}' will run the delegated prompt in the background when this turn completes."
        ),
        (OpenDocumentMode::Open, true) => format!(
            "ok: '{title}' will open and start its conversation with the provided prompt when this turn completes."
        ),
        (OpenDocumentMode::Open, false) => format!(
            "ok: '{title}' will open when this turn completes."
        ),
    }
}

/// Issue #1533 / REQ-PAP-406 / DET-PAP-409 (DD-196): validate the operations
/// against the working state with the turn's earlier operations applied, and
/// record them as turn state. The working body is not changed: the caller
/// writes them after the body, against the stored state.
pub(crate) const MAX_STATE_OPERATIONS: usize = 32;

pub(crate) fn run_set_document_state(
    call: &ToolCall,
    document_turn: bool,
    working: &str,
    recorded: &mut Vec<crate::document_state::StateOperation>,
) -> String {
    use crate::document_state::{apply_operations, StateOperation};
    if !document_turn {
        return "error: a document's saved values can only be set in that document's own conversation".into();
    }
    let Some(list) = call
        .arguments
        .get("operations")
        .and_then(serde_json::Value::as_array)
    else {
        return "error: operations must be a list of {op, path, value} objects".into();
    };
    if list.is_empty() {
        return "error: give at least one operation".into();
    }
    if list.len() > MAX_STATE_OPERATIONS {
        return format!("error: give at most {MAX_STATE_OPERATIONS} operations in one call");
    }
    let mut operations = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        // OpenAI strict mode sends every property, so a delete arrives with
        // `"value": null`; a delete carries no value.
        let mut item = item.clone();
        if let Some(object) = item.as_object_mut() {
            if object.get("op").and_then(serde_json::Value::as_str) == Some("delete")
                && object.get("value").is_some_and(serde_json::Value::is_null)
            {
                object.remove("value");
            }
        }
        match serde_json::from_value::<StateOperation>(item) {
            Ok(operation) => operations.push(operation),
            Err(error) => {
                return format!(
                    "error: operation {} is not {{\"op\":\"set\",\"path\":[…],\"value\":…}} or {{\"op\":\"delete\",\"path\":[…]}}: {error}",
                    index + 1
                )
            }
        }
    }
    let current = tools::state_json(&tools::strip(working))
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    let mut combined = recorded.clone();
    combined.extend(operations.iter().cloned());
    if let Err(reason) = apply_operations(&current, &combined) {
        return format!("error: {reason}");
    }
    let count = operations.len();
    recorded.extend(operations);
    format!(
        "ok: set_document_state recorded {count} operation(s); the document's state is written when this turn finishes, and the document then shows it from papyrus.state.get()."
    )
}

/// DET-PAP-146: the `insert_image` branch — resolve and disclose the local
/// read, prepare the bytes for embedding, and apply the placement through the
/// one funnel every write passes. Never touches upload consent: nothing is
/// transmitted. On success the working copy is advanced and the canvas event
/// sent; the returned text is the tool result either way.
pub(crate) async fn run_insert_image(
    call: &ToolCall,
    sources: Option<(&LocalSourceStore, &str, &SearchLimits)>,
    browser_capture: Option<(&crate::website_browser::WebsiteBrowserStore, &str, &str)>,
    working: &mut String,
    strict: bool,
    events: &UnboundedSender<serde_json::Value>,
) -> String {
    let source_id = match arg_str(call, "source_id") {
        Ok(value) => value,
        Err(message) => return format!("error: {message}"),
    };
    let relative = call
        .arguments
        .get("path")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let (alt, placement) = match image_arguments(call) {
        Ok(value) => value,
        Err(error) => return format!("error: {error}"),
    };
    if let Some((browser_store, document_id, turn_id)) = browser_capture {
        if let Some(capture) = browser_store.capture_for_turn(document_id, turn_id, &source_id) {
            if !relative.is_empty() {
                return "error: website capture path must be empty".into();
            }
            let prepared = match crate::doc_images::prepare_for_embedding(capture.bytes.as_slice())
            {
                Ok(prepared) => prepared,
                Err(error) => return format!("error: {error}"),
            };
            let inherited_locks = sources
                .map(|(store, id, _)| store.inherited_locks(id))
                .unwrap_or_default();
            return insert_prepared_image(
                prepared,
                &alt,
                placement,
                working,
                strict,
                events,
                None,
                &inherited_locks,
            );
        }
    }
    let Some((source_store, document_id, _)) = sources else {
        return "error: no matching live website capture or attached picture source is available in this turn".into();
    };
    if let Some(refusal) = await_symlink_consent(
        source_store,
        document_id,
        &source_id,
        &relative,
        "insert_image",
        events,
    )
    .await
    {
        let _ = events.send(json!({ "type": "source_access", "access": refusal.disclosure }));
        return refusal.result_text;
    }
    let (bytes, access) = source_store.read_for_insertion(document_id, &source_id, &relative);
    let _ = events.send(json!({ "type": "source_access", "access": access.disclosure }));
    let Some(bytes) = bytes else {
        return access.result_text;
    };
    let prepared = match crate::doc_images::prepare_for_embedding(&bytes) {
        Ok(prepared) => prepared,
        Err(error) => return format!("error: {error}"),
    };
    let inherited_locks = source_store.inherited_locks(document_id);
    insert_prepared_image(
        prepared,
        &alt,
        placement,
        working,
        strict,
        events,
        None,
        &inherited_locks,
    )
}

fn optional_nonempty_str(call: &ToolCall, key: &str) -> Result<Option<String>, String> {
    match call.arguments.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Err(format!("{key} must not be empty"))
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn optional_reference_handles(call: &ToolCall) -> Result<Vec<String>, String> {
    match call.arguments.get("reference_handles") {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(serde_json::Value::Array(items)) => {
            if items.len() > crate::illustrations::MAX_REFERENCE_IMAGES {
                return Err(format!(
                    "reference_handles accepts at most {} handles",
                    crate::illustrations::MAX_REFERENCE_IMAGES
                ));
            }
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let Some(raw) = item.as_str() else {
                    return Err(format!("reference_handles[{index}] must be a string"));
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(format!("reference_handles[{index}] must not be empty"));
                }
                out.push(trimmed.to_owned());
            }
            Ok(out)
        }
        Some(_) => Err("reference_handles must be an array of strings".into()),
    }
}

/// REQ-PAP-439 / DET-PAP-455: generate or revise a document illustration
/// via the Settings-configured backend, enforcing the local-writing cloud
/// privacy consent boundary and embedding via `doc_images`.
pub(crate) async fn run_generate_illustration_guarded(
    call: &ToolCall,
    illustrations: Option<&crate::authoring::turn::IllustrationContext<'_>>,
    working: &mut String,
    strict: bool,
    inherited_locks: &[crate::reader_access::InheritedLock],
    events: &UnboundedSender<serde_json::Value>,
) -> String {
    use crate::illustrations::consent::{is_local_writing_provider, IllustrationConsentDecision};
    use crate::illustrations::gemini::GeminiIllustrationBackend;
    use crate::illustrations::{
        resolve_document_image, IllustrationBackend, IllustrationError, IllustrationRequest,
        ALLOWED_ASPECT_RATIOS, MAX_PROMPT_CHARS,
    };
    use crate::tool_controls::IllustrationProvider;

    let Some(ctx) = illustrations else {
        return "error: document illustrations are unavailable in this turn".into();
    };
    let settings = match ctx.tool_settings.get() {
        Ok(settings) => settings,
        Err(error) => return format!("error: {error}"),
    };
    let gemini_key_configured = ctx.models.has_gemini_key();
    let Some(effective_provider) = settings
        .illustrations
        .effective_provider(gemini_key_configured)
    else {
        return format!("error: {}", IllustrationError::Disabled);
    };

    let Some(arguments) = call.arguments.as_object() else {
        return "error: generate_illustration arguments must be an object".into();
    };
    const ALLOWED: [&str; 7] = [
        "prompt",
        "alt",
        "id",
        "position",
        "aspect_ratio",
        "edit_handle",
        "reference_handles",
    ];
    if let Some(unknown) = arguments
        .keys()
        .find(|key| !ALLOWED.contains(&key.as_str()))
    {
        return format!("error: unknown generate_illustration field '{unknown}'");
    }

    let prompt = match arg_str(call, "prompt") {
        Ok(value) => value.trim().to_owned(),
        Err(error) => return format!("error: {error}"),
    };
    if prompt.is_empty() {
        return "error: prompt must not be empty".into();
    }
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return format!("error: prompt must be at most {MAX_PROMPT_CHARS} characters");
    }
    let (alt, placement) = match image_arguments(call) {
        Ok(value) => value,
        Err(error) => return format!("error: {error}"),
    };
    let aspect_ratio = match optional_nonempty_str(call, "aspect_ratio") {
        Ok(Some(value)) => {
            if !ALLOWED_ASPECT_RATIOS.contains(&value.as_str()) {
                return format!(
                    "error: aspect_ratio must be one of {}",
                    ALLOWED_ASPECT_RATIOS.join(", ")
                );
            }
            Some(value)
        }
        Ok(None) => None,
        Err(error) => return format!("error: {error}"),
    };
    let edit_handle = match optional_nonempty_str(call, "edit_handle") {
        Ok(value) => value,
        Err(error) => return format!("error: {error}"),
    };
    let reference_handles = match optional_reference_handles(call) {
        Ok(value) => value,
        Err(error) => return format!("error: {error}"),
    };

    let edit_image = match edit_handle {
        Some(handle) => match resolve_document_image(working, &handle) {
            Ok(image) => Some(image),
            Err(error) => return format!("error: {error}"),
        },
        None => None,
    };
    let mut reference_images = Vec::with_capacity(reference_handles.len());
    for handle in reference_handles {
        match resolve_document_image(working, &handle) {
            Ok(image) => reference_images.push(image),
            Err(error) => return format!("error: {error}"),
        }
    }

    if effective_provider == IllustrationProvider::Gemini
        && is_local_writing_provider(ctx.writing_provider)
        && !ctx.consent.preapproved(ctx.document_id)
    {
        let (consent_prompt, receiver) = ctx.consent.begin_consent(
            ctx.document_id,
            ctx.turn_id,
            ctx.writing_model_label,
            effective_provider.as_str(),
            &prompt,
            reference_images.len() + usize::from(edit_image.is_some()),
        );
        let _ = events.send(json!({
            "type": "illustration_cloud_consent_required",
            "request_id": consent_prompt.request_id,
            "writing_model_label": consent_prompt.writing_model_label,
            "provider": consent_prompt.provider,
            "prompt_preview": consent_prompt.prompt_preview,
            "reference_count": consent_prompt.reference_count,
        }));
        let decision = tokio::time::timeout(std::time::Duration::from_secs(300), receiver)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(IllustrationConsentDecision::Deny);
        if decision == IllustrationConsentDecision::Deny {
            return format!("error: {}", IllustrationError::ConsentDenied);
        }
    }

    let request = IllustrationRequest {
        prompt,
        aspect_ratio,
        edit_image,
        reference_images,
    };

    let (backend, model_label, emits_generating): (
        std::sync::Arc<dyn IllustrationBackend>,
        String,
        bool,
    ) = if let Some(override_backend) = &ctx.backend_override {
        (override_backend.clone(), "custom".to_owned(), false)
    } else if effective_provider == IllustrationProvider::Local {
        match crate::illustrations::local::LocalFluxIllustrationBackend::from_env(Some(
            events.clone(),
        )) {
            Ok(local) => (
                std::sync::Arc::new(local),
                "flux-2-klein-4b".to_owned(),
                true,
            ),
            Err(error) => return format!("error: {error}"),
        }
    } else {
        match ctx.models.resolve_gemini_image_target().await {
            Ok((base_url, api_key, model_id)) => (
                std::sync::Arc::new(GeminiIllustrationBackend::new(
                    base_url,
                    api_key,
                    model_id.clone(),
                )),
                model_id,
                false,
            ),
            Err(error) => return format!("error: {error}"),
        }
    };

    if !emits_generating {
        let _ = events.send(json!({
            "type": "illustration_progress",
            "stage": "generating",
            "provider": effective_provider.as_str(),
            "model": model_label,
        }));
    }

    let generated = match backend.generate(&request).await {
        Ok(result) => result,
        Err(error) => {
            let _ = events.send(json!({
                "type": "illustration_progress",
                "stage": "done",
                "provider": effective_provider.as_str(),
                "model": model_label,
            }));
            return format!("error: {error}");
        }
    };

    let _ = events.send(json!({
        "type": "illustration_progress",
        "stage": "embedding",
        "provider": effective_provider.as_str(),
        "model": generated.model_id,
    }));

    let prepared = match crate::doc_images::prepare_for_embedding(&generated.bytes) {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = events.send(json!({
                "type": "illustration_progress",
                "stage": "done",
                "provider": effective_provider.as_str(),
                "model": generated.model_id,
            }));
            return format!("error: {error}");
        }
    };

    let outcome = insert_prepared_image(
        prepared,
        &alt,
        placement,
        working,
        strict,
        events,
        None,
        inherited_locks,
    );
    let _ = events.send(json!({
        "type": "illustration_progress",
        "stage": "done",
        "provider": effective_provider.as_str(),
        "model": generated.model_id,
    }));
    outcome
}

pub(crate) async fn run_insert_image_from_url_guarded(
    call: &ToolCall,
    working: &mut String,
    strict: bool,
    inherited_locks: &[crate::reader_access::InheritedLock],
    events: &UnboundedSender<serde_json::Value>,
) -> String {
    run_insert_image_from_url_with_fetch_guarded(
        call,
        working,
        strict,
        inherited_locks,
        events,
        |url| {
            let url = url.to_string();
            async move { crate::remote_images::fetch(&url).await }
        },
    )
    .await
}

#[cfg(test)]
pub(crate) async fn run_insert_image_from_url_with_fetch<F, Fut>(
    call: &ToolCall,
    working: &mut String,
    strict: bool,
    events: &UnboundedSender<serde_json::Value>,
    fetch: F,
) -> String
where
    F: FnOnce(&str) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    run_insert_image_from_url_with_fetch_guarded(call, working, strict, &[], events, fetch).await
}

async fn run_insert_image_from_url_with_fetch_guarded<F, Fut>(
    call: &ToolCall,
    working: &mut String,
    strict: bool,
    inherited_locks: &[crate::reader_access::InheritedLock],
    events: &UnboundedSender<serde_json::Value>,
    fetch: F,
) -> String
where
    F: FnOnce(&str) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    let (alt, placement) = match image_arguments(call) {
        Ok(value) => value,
        Err(error) => return format!("error: {error}"),
    };
    let url = match arg_str(call, "url") {
        Ok(value) => value,
        Err(error) => return format!("error: {error}"),
    };
    let bytes = match fetch(&url).await {
        Ok(bytes) => bytes,
        Err(error) => return format!("error: {error}"),
    };
    let prepared = match crate::doc_images::prepare_for_embedding(&bytes) {
        Ok(prepared) => prepared,
        Err(error) => return format!("error: {error}"),
    };
    insert_prepared_image(
        prepared,
        &alt,
        placement,
        working,
        strict,
        events,
        None,
        inherited_locks,
    )
}

/// REQ-PAP-249 / DET-PAP-233: locally crop an embedded document image and
/// insert the new self-contained result without consuming its source.
#[cfg(test)]
pub(crate) fn run_cut_and_paste(
    call: &ToolCall,
    working: &mut String,
    strict: bool,
    events: &UnboundedSender<serde_json::Value>,
) -> String {
    run_cut_and_paste_guarded(call, working, strict, &[], events)
}

pub(crate) fn run_cut_and_paste_guarded(
    call: &ToolCall,
    working: &mut String,
    strict: bool,
    inherited_locks: &[crate::reader_access::InheritedLock],
    events: &UnboundedSender<serde_json::Value>,
) -> String {
    let Some(arguments) = call.arguments.as_object() else {
        return "error: cut_and_paste arguments must be an object".into();
    };
    const FIELDS: [&str; 8] = [
        "handle", "x", "y", "width", "height", "alt", "id", "position",
    ];
    if arguments.len() != FIELDS.len()
        || FIELDS.iter().any(|field| !arguments.contains_key(*field))
        || arguments
            .keys()
            .any(|field| !FIELDS.contains(&field.as_str()))
    {
        return "error: cut_and_paste accepts exactly handle, x, y, width, height, alt, id, and position".into();
    }
    let handle = match arg_str(call, "handle") {
        Ok(value) => normalize_handle(&value),
        Err(error) => return format!("error: {error}"),
    };
    if handle.len() != 16 || !handle.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return "error: handle must be the 16-character value from a papyrus-image reference"
            .into();
    }
    let number = |name: &str, positive: bool| -> Result<u32, String> {
        let value = call
            .arguments
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| format!("{name} must be a non-negative integer"))?;
        if positive && value == 0 {
            return Err(format!("{name} must be a positive integer"));
        }
        u32::try_from(value).map_err(|_| format!("{name} is too large"))
    };
    let (x, y, width, height) = match (
        number("x", false),
        number("y", false),
        number("width", true),
        number("height", true),
    ) {
        (Ok(x), Ok(y), Ok(width), Ok(height)) => (x, y, width, height),
        (Err(error), _, _, _)
        | (_, Err(error), _, _)
        | (_, _, Err(error), _)
        | (_, _, _, Err(error)) => return format!("error: {error}"),
    };
    let (alt, placement) = match image_arguments(call) {
        Ok((alt, Some(placement))) => (alt, placement),
        Ok((_, None)) => {
            return "error: cut_and_paste requires an existing target id and position".into()
        }
        Err(error) => return format!("error: {error}"),
    };
    let source_uri = match crate::doc_images::image_map([working.as_str()]).remove(&handle) {
        Some(uri) => uri,
        None => return format!("error: no image in this document has handle '{handle}'"),
    };
    let prepared =
        match crate::doc_images::crop_embedded_image(working, &handle, x, y, width, height) {
            Ok(prepared) => prepared,
            Err(error) => return format!("error: {error}"),
        };
    insert_prepared_image(
        prepared,
        &alt,
        Some(placement),
        working,
        strict,
        events,
        Some(&source_uri),
        inherited_locks,
    )
}

pub(crate) fn file_read_range(call: &ToolCall) -> Result<FileReadRange, String> {
    const VALID: &str = super::FILE_READ_VALID_ARGUMENTS;
    let object = call
        .arguments
        .as_object()
        .ok_or_else(|| format!("file_read arguments must be an object; {VALID}"))?;
    let allowed = ["source_id", "path", "range_mode", "offset", "count"];
    if let Some(name) = object.keys().find(|name| !allowed.contains(&name.as_str())) {
        return Err(format!("unknown file_read field '{name}'; {VALID}"));
    }
    let mode = object
        .get("range_mode")
        .and_then(|value| value.as_str())
        .ok_or_else(|| format!("file_read range_mode is required; {VALID}"))?;
    let offset = object
        .get("offset")
        .and_then(|value| value.as_u64())
        .ok_or_else(|| format!("file_read offset must be a non-negative integer; {VALID}"))?;
    let count = object
        .get("count")
        .and_then(|value| value.as_u64())
        .filter(|count| *count > 0)
        .ok_or_else(|| format!("file_read count must be a positive integer; {VALID}"))?;
    let count =
        usize::try_from(count).map_err(|_| format!("file_read count is too large; {VALID}"))?;
    match mode {
        "bytes" => Ok(FileReadRange::Bytes { offset, count }),
        "lines" if offset > 0 => Ok(FileReadRange::Lines {
            start: offset,
            count,
        }),
        "lines" => Err(format!(
            "file_read line offset is one-based and must be at least 1; {VALID}"
        )),
        _ => Err(format!(
            "file_read range_mode must be 'bytes' or 'lines'; {VALID}"
        )),
    }
}

/// REQ-PAP-152: assemble a search request from the model's arguments. Every
/// error names what to fix, because the model is the one who has to fix it.
pub(crate) fn search_request(
    call: &ToolCall,
    limits: &SearchLimits,
) -> Result<SearchRequest, String> {
    fn text(call: &ToolCall, key: &str) -> Option<String> {
        call.arguments
            .get(key)
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }
    fn size(call: &ToolCall, key: &str) -> Option<u64> {
        call.arguments.get(key).and_then(|value| value.as_u64())
    }
    fn moment(call: &ToolCall, key: &str) -> Result<Option<SystemTime>, String> {
        let Some(value) = text(call, key) else {
            return Ok(None);
        };
        let parsed =
            time::OffsetDateTime::parse(&value, &time::format_description::well_known::Rfc3339)
                .map_err(|_| {
                    format!("{key} must be an RFC 3339 time such as 2026-07-28T09:00:00Z")
                })?;
        Ok(Some(SystemTime::from(parsed)))
    }
    let mode = match text(call, "mode") {
        Some(mode) => MatchMode::parse(&mode).map_err(|error| error.to_string())?,
        None => MatchMode::Literal,
    };
    Ok(SearchRequest {
        relative: call
            .arguments
            .get("path")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string(),
        query: text(call, "query"),
        name_pattern: text(call, "name_pattern"),
        mode,
        context_lines: size(call, "context_lines")
            .map(|value| value as usize)
            .unwrap_or(2)
            .min(limits.max_context_lines),
        max_results: size(call, "max_results")
            .map(|value| value.clamp(1, limits.max_matches as u64) as usize)
            .unwrap_or(limits.max_matches.min(50)),
        modified_after: moment(call, "modified_after")?,
        modified_before: moment(call, "modified_before")?,
        min_size: size(call, "min_size"),
        max_size: size(call, "max_size"),
        cursor: text(call, "cursor"),
        // Replaced by the capability layer, which is what knows the chat.
        scope: String::new(),
    })
}

pub(crate) async fn await_symlink_consent(
    source_store: &LocalSourceStore,
    document_id: &str,
    source_id: &str,
    relative: &str,
    operation: &str,
    events: &UnboundedSender<serde_json::Value>,
) -> Option<ToolAccessResult> {
    loop {
        let encounter =
            match source_store.symlink_consent_required(document_id, source_id, relative) {
                Ok(Some(encounter)) => encounter,
                Ok(None) | Err(_) => return None,
            };
        let (prompt, receiver) = source_store.begin_symlink_consent(document_id, encounter);
        let _ = events.send(json!({
            "type": "source_consent_required",
            "request_id": &prompt.request_id,
            "link_path": &prompt.link_path,
            "target_path": &prompt.target_path,
            "target_kind": &prompt.target_kind,
        }));
        let decision = tokio::time::timeout(std::time::Duration::from_secs(300), receiver).await;
        match decision {
            Ok(Ok(SymlinkConsentDecision::Once | SymlinkConsentDecision::Always)) => continue,
            Ok(Ok(SymlinkConsentDecision::Deny)) => {
                source_store.discard_once_symlink_approvals(document_id, source_id);
                let declined = crate::local_sources::SourceError::SymlinkDeclined;
                let disclosure = source_store.record_refusal(
                    document_id,
                    operation,
                    &prompt.link_path,
                    None,
                    &declined,
                );
                return Some(ToolAccessResult {
                    result_text: format!("error: {declined}"),
                    disclosure,
                });
            }
            Ok(Err(_)) | Err(_) => {
                source_store.cancel_symlink_consent(&prompt.request_id);
                source_store.discard_once_symlink_approvals(document_id, source_id);
                let unanswered = crate::local_sources::SourceError::SymlinkUnanswered;
                let disclosure = source_store.record_refusal(
                    document_id,
                    operation,
                    &prompt.link_path,
                    None,
                    &unanswered,
                );
                return Some(ToolAccessResult {
                    result_text: format!("error: {unanswered}"),
                    disclosure,
                });
            }
        }
    }
}

/// REQ-PAP-162 (issue #1650) / DET-PAP-418 (issue #1687): one `get_outline`
/// part of the edited document; `after` continues where the last part ended,
/// within `budget` bytes.
pub(crate) fn outline_part(annotated: &str, call: &ToolCall, budget: usize) -> ToolOutcome {
    let items = tools::outline(annotated);
    let result_text = if items.is_empty() {
        "(document is empty)".to_string()
    } else {
        let after = call.arguments.get("after").and_then(|value| value.as_str());
        tools::outline_page_within(&items, after, budget, |_, it| {
            let indent = "  ".repeat(it.depth);
            format!("{indent}{} <{}> {}", it.id, it.tag, it.preview)
        })
        .unwrap_or_else(|message| format!("error: {message}"))
    };
    ToolOutcome {
        result_text,
        new_body: None,
    }
}

/// DET-PAP-020: execute one tool call against the annotated working copy. Read
/// tools return content and leave `new_body` None; write tools return the new
/// annotated body. Errors are returned as `result_text` so the model corrects.
pub fn dispatch(
    call: &ToolCall,
    annotated: &str,
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
) -> ToolOutcome {
    dispatch_with_images(
        call,
        annotated,
        "",
        &[],
        strict,
        history,
        components,
        plugins,
    )
}

/// DET-PAP-147 (DD-109): the same funnel with the pre-turn body supplied, so a
/// placeholder in a model-authored fragment resolves against the union of what
/// the document held before the turn and what the working copy holds now —
/// which is what lets a figure move by delete-and-reinsert within one turn.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_with_images(
    call: &ToolCall,
    annotated: &str,
    pre_turn_body: &str,
    reference_bodies: &[String],
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
) -> ToolOutcome {
    let read_only = |text: String| ToolOutcome {
        result_text: text,
        new_body: None,
    };
    let err = |m: String| ToolOutcome {
        result_text: format!("error: {m}"),
        new_body: None,
    };
    // DD-109: every fragment a write tool accepts is re-inflated before it is
    // applied; a handle that resolves to nothing refuses rather than storing a
    // hollow image.
    let inflate = |html: String| -> Result<String, String> {
        validate_authored_fragment(&html)?;
        if !crate::doc_images::has_placeholder(&html) {
            return Ok(html);
        }
        // DD-109's union, widened by DET-PAP-156: the pre-turn body, the
        // working copy, and the live bodies of the chat's references. Issue
        // #1650: encoded data blocks resolve through the same union.
        let map = crate::doc_images::embedded_map(
            [pre_turn_body, annotated]
                .into_iter()
                .chain(reference_bodies.iter().map(String::as_str)),
        );
        crate::doc_images::reinflate(&html, &map).map_err(|error| error.to_string())
    };

    let op = match call.name.as_str() {
        "use_skill" => {
            // DD-023 activation: load the full instructions on demand.
            let name = match arg_str(call, "name") {
                Ok(n) => n,
                Err(m) => return err(m),
            };
            return match plugins.activate_skill(&name) {
                Ok(activated) => {
                    let mut text = activated.skill.instructions;
                    if !activated.resources.is_empty() {
                        text.push_str(&format!(
                            "\n\nBundled files (fetch with read_skill_file): {}",
                            activated.resources.join(", ")
                        ));
                    }
                    let locked_servers = plugins
                        .locked_skill_gated_servers_for_installation(&activated.installation_id);
                    if !locked_servers.is_empty() {
                        text.push_str(&format!(
                            "\n\nNote: This plugin's MCP server(s) ({}) have \"Only via plugin Skill\" enabled and are locked on this turn because the user did not invoke /{name} directly as a slash command. Their MCP tools are not in this turn's tool catalogue — do not search for them with find_tools or call them. Briefly tell the user to re-send starting with /{name} directly (without wrapping backticks or quotes) or turn off \"Only via plugin Skill\" in Settings → Agent Plugins.",
                            locked_servers.join(", ")
                        ));
                    }
                    read_only(text)
                }
                Err(error) => err(error),
            };
        }
        "read_skill_file" => {
            // DD-023 execution: a bundled asset, confined to the skill folder.
            let skill = match arg_str(call, "skill") {
                Ok(s) => s,
                Err(m) => return err(m),
            };
            let path = match arg_str(call, "path") {
                Ok(p) => p,
                Err(m) => return err(m),
            };
            return match plugins.read_skill_resource(&skill, &path) {
                Ok(content) => read_only(content),
                Err(error) => err(error),
            };
        }
        "get_outline" => {
            return outline_part(annotated, call, tools::READ_BUDGET);
        }
        "find_in_document" => {
            // REQ-PAP-414 / DET-PAP-418 (issue #1687): read-only text search.
            let query = match arg_str(call, "query") {
                Ok(query) => query,
                Err(message) => return err(message),
            };
            let limit = call.arguments.get("limit").and_then(|value| value.as_i64());
            return match tools::find_in_document(annotated, &query, limit) {
                Ok(found) => read_only(found),
                Err(message) => err(message),
            };
        }
        "read_chat_history" => {
            // DD-015: pull-based recall — the stored history read by the route
            // BEFORE this turn (the current instruction is appended only after
            // the loop, so it can never echo back).
            return read_only(crate::authoring::history::recent(
                history,
                call.arguments.get("count").and_then(|value| value.as_u64()),
            ));
        }
        "list_components" => {
            // DD-016: the design system's vocabulary, pulled on demand.
            if components.is_empty() {
                return read_only("(this design defines no components)".into());
            }
            let listing = components
                .iter()
                .map(|c| {
                    let marker = if c.interactive { " [interactive]" } else { "" };
                    format!("{} — {}{marker}", c.name, c.description)
                })
                .collect::<Vec<_>>()
                .join("\n");
            return read_only(listing);
        }
        "read_component" => {
            let name = match arg_str(call, "name") {
                Ok(n) => n,
                Err(m) => return err(m),
            };
            return match components.iter().find(|c| c.name == name) {
                Some(c) => read_only(c.template.clone()),
                None => err(format!(
                    "unknown component '{name}'; available: {}",
                    if components.is_empty() {
                        "(none)".to_string()
                    } else {
                        components
                            .iter()
                            .map(|c| c.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                )),
            };
        }
        "read_element" => {
            let id = match arg_str(call, "id") {
                Ok(i) => i,
                Err(m) => return err(m),
            };
            let offset = call
                .arguments
                .get("offset")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as usize;
            return match tools::read_element(annotated, &id) {
                // REQ-PAP-162: what leaves for the model is a view — each
                // embedded image rides as its placeholder, and (issue #1650)
                // a large element comes in parts within the read budget.
                Ok(html) => {
                    match tools::element_page(&id, &crate::doc_images::substitute(&html), offset) {
                        Ok(part) => read_only(part),
                        Err(message) => err(message),
                    }
                }
                Err(e) => err(e.to_string()),
            };
        }
        "replace_element" => match (arg_str(call, "id"), arg_str(call, "html")) {
            (Ok(id), Ok(html)) => match inflate(html) {
                Ok(html) => EditOp::ReplaceElement { id, html },
                Err(m) => return err(m),
            },
            (Err(m), _) | (_, Err(m)) => return err(m),
        },
        "edit_script" => {
            let id = match arg_str(call, "id") {
                Ok(id) => id,
                Err(message) => return err(message),
            };
            let mut edits = match script_replacements(call) {
                Ok(edits) => edits,
                Err(message) => return err(message),
            };
            for edit in &mut edits {
                edit.old_code = match inflate(std::mem::take(&mut edit.old_code)) {
                    Ok(code) => code,
                    Err(message) => return err(message),
                };
                edit.new_code = match inflate(std::mem::take(&mut edit.new_code)) {
                    Ok(code) => code,
                    Err(message) => return err(message),
                };
            }
            EditOp::EditScript { id, edits }
        }
        "insert_before" => match (arg_str(call, "id"), arg_str(call, "html")) {
            (Ok(id), Ok(html)) => match inflate(html) {
                Ok(html) => EditOp::InsertBefore { id, html },
                Err(m) => return err(m),
            },
            (Err(m), _) | (_, Err(m)) => return err(m),
        },
        "insert_after" => match (arg_str(call, "id"), arg_str(call, "html")) {
            (Ok(id), Ok(html)) => match inflate(html) {
                Ok(html) => EditOp::InsertAfter { id, html },
                Err(m) => return err(m),
            },
            (Err(m), _) | (_, Err(m)) => return err(m),
        },
        "append_document" => match arg_str(call, "html") {
            Ok(html) => match inflate(html) {
                Ok(html) => EditOp::AppendDocument { html },
                Err(m) => return err(m),
            },
            Err(m) => return err(m),
        },
        "append_child" => match (arg_str(call, "id"), arg_str(call, "html")) {
            (Ok(id), Ok(html)) => match inflate(html) {
                Ok(html) => EditOp::AppendChild { id, html },
                Err(m) => return err(m),
            },
            (Err(m), _) | (_, Err(m)) => return err(m),
        },
        "set_reader_access" => return set_reader_access(annotated, call),
        "delete_element" => match arg_str(call, "id") {
            Ok(id) => EditOp::DeleteElement { id },
            Err(m) => return err(m),
        },
        "replace_document" => match arg_str(call, "html") {
            Ok(html) => match inflate(html) {
                Ok(html) => EditOp::ReplaceDocument { html },
                Err(m) => return err(m),
            },
            Err(m) => return err(m),
        },
        other => return err(format!("unknown tool '{other}'")),
    };

    match tools::apply(annotated, &op, strict) {
        Ok(new_body) => ToolOutcome {
            result_text: format!("ok: {} applied", call.name),
            new_body: Some(new_body),
        },
        Err(e) => err(e.to_string()),
    }
}

/// REQ-PAP-386 / DET-PAP-381 (issue #1484): open or lock elements for recipients.
/// All named elements change, or none: one unknown id refuses the call.
pub(crate) fn set_reader_access(annotated: &str, call: &ToolCall) -> ToolOutcome {
    let err = |m: String| ToolOutcome {
        result_text: format!("error: {m}"),
        new_body: None,
    };
    let ids: Vec<String> = match call
        .arguments
        .get("ids")
        .and_then(serde_json::Value::as_array)
    {
        Some(ids) if !ids.is_empty() => {
            match ids
                .iter()
                .map(|id| id.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
            {
                Some(ids) => ids,
                None => return err("ids must be element ids from get_outline".into()),
            }
        }
        _ => return err("name at least one element id from get_outline".into()),
    };
    let Some(open) = call
        .arguments
        .get("open")
        .and_then(serde_json::Value::as_bool)
    else {
        return err("say whether to open (true) or lock (false) the elements".into());
    };
    // Issue #1515: opening needs no slices. Without them the parts' text and
    // fields open; with them the mark also names the state its fields write.
    let slices: Option<Vec<String>> = if open {
        let raw: Vec<&str> = call
            .arguments
            .get("slices")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(serde_json::Value::as_str).collect())
            .unwrap_or_default();
        let joined = raw.join(" ");
        let slices: Vec<String> = crate::reader_access::slice_tokens(&joined)
            .map(str::to_string)
            .collect();
        (!slices.is_empty()).then_some(slices)
    } else {
        None
    };
    let mut body = annotated.to_string();
    for id in &ids {
        let op = tools::EditOp::SetReaderAccess {
            id: id.clone(),
            open,
            slices: slices.clone(),
        };
        body = match tools::apply(&body, &op, false) {
            Ok(next) => next,
            Err(error) => return err(error.to_string()),
        };
    }
    let what = match (open, &slices) {
        (true, Some(slices)) => format!(
            "opened for recipients: their text and fields, with fields writing {}",
            slices.join(", ")
        ),
        (true, None) => {
            "opened for recipients: they can write in its text and fill in its fields".to_string()
        }
        (false, _) => "locked for recipients".to_string(),
    };
    ToolOutcome {
        result_text: format!("ok: {} {what}", ids.join(", ")),
        new_body: Some(body),
    }
}
