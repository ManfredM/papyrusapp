//! DET-PAP-441 (issue #1756): the part of the tool loop's per-call path that
//! a direct call and a script's call share — the helper-role rule, the
//! Library's answer and the reads of attached files, folders and referenced
//! documents with their consent question and disclosure, and the write path
//! of the element edits (DET-PAP-443).

use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

use super::*;
use crate::llm::{ToolCall, ToolSpec};

/// The turn's attached-source store, its document and its search limits.
pub(super) type Sources<'a> = Option<(&'a LocalSourceStore, &'a str, &'a SearchLimits)>;

pub(super) const HELPER_ROLE: &str =
    "parallel helpers gather and prepare information; they do not write the live document";
pub(super) const LIBRARY_UNAVAILABLE: &str = "library tools are unavailable in this conversation";
const NO_READING: &str = "error: the selected model cannot read files or folders";
const NO_STORE: &str = "error: local folder access is unavailable in this context";

/// Issue #814: helpers gather and prepare information. In a helper's turn
/// (one that advertises `submit_report`), a tool that is not advertised or
/// that reaches the live document — directly or through a plugin's side
/// effect — is refused.
pub(super) fn helper_role_refusal(
    specs: &[ToolSpec],
    plugins: &PluginAuthoringSnapshot,
    name: &str,
) -> Option<&'static str> {
    if !specs.iter().any(|spec| spec.name == "submit_report") {
        return None;
    }
    let advertised = specs.iter().any(|spec| spec.name == name);
    (!advertised
        || live_document_mutation_effect(name)
        || plugins.has_live_document_side_effect(name))
    .then_some(HELPER_ROLE)
}

/// How a source read ended, for the loop's after-call bookkeeping.
#[derive(Debug, PartialEq)]
pub(super) enum SourceAnswer {
    /// Refused before any access; the loop writes it without bookkeeping.
    Refused(String),
    /// The read's result text, an error included.
    Answered(String),
}

impl SourceAnswer {
    pub(super) fn into_text(self) -> String {
        match self {
            Self::Refused(text) | Self::Answered(text) => text,
        }
    }
}

fn named_source(call: &ToolCall) -> Option<&str> {
    call.arguments
        .get("source_id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// The calls `source_read` answers: the attached-file tools, and the two
/// document readers aimed at a referenced document (DET-PAP-156).
pub(super) fn is_source_read(call: &ToolCall) -> bool {
    matches!(
        call.name.as_str(),
        "list_directory" | "file_read" | "line_count" | "search_files"
    ) || (matches!(call.name.as_str(), "get_outline" | "read_element")
        && named_source(call).is_some())
}

/// A source read, gated by the read capability (DD-112), with the
/// symbolic-link consent question (DD-096) and the `source_access`
/// disclosure event.
pub(super) async fn source_read(
    read_tools: bool,
    sources: Sources<'_>,
    events: &UnboundedSender<Value>,
    call: &ToolCall,
) -> SourceAnswer {
    if matches!(call.name.as_str(), "get_outline" | "read_element") {
        return SourceAnswer::Answered(reference_read(read_tools, sources, events, call));
    }
    // DD-112: the reading tools are omitted from this model's advertised
    // set; a manipulated or hallucinated call is refused here so no client
    // state can widen what the capability gates.
    if !read_tools {
        return SourceAnswer::Refused(NO_READING.into());
    }
    let Some((source_store, document_id, search_limits)) = sources else {
        return SourceAnswer::Refused(NO_STORE.into());
    };
    let source_id = arg_str(call, "source_id");
    let relative = call
        .arguments
        .get("path")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let refusal = |operation: &str, error: String| {
        let error = crate::local_sources::SourceError::Argument(error);
        let disclosure =
            source_store.record_refusal(document_id, operation, relative, None, &error);
        crate::local_sources::ToolAccessResult {
            result_text: format!("error: {error}"),
            disclosure,
        }
    };
    let access = match (call.name.as_str(), source_id) {
        ("list_directory", Ok(source_id)) => match await_symlink_consent(
            source_store,
            document_id,
            &source_id,
            relative,
            "list_directory",
            events,
        )
        .await
        {
            Some(refusal) => refusal,
            None => source_store.list_directory(document_id, &source_id, relative),
        },
        // REQ-PAP-152: consent applies to the path the search *starts* at,
        // exactly as for a listing. Links met further in are skipped, not
        // asked about (DD-096).
        ("search_files", source_id) => match search_request(call, search_limits) {
            // REQ-PAP-153: no source named means every source, each searched
            // from its own root — so nothing here can cross a symbolic link
            // and no consent question can arise.
            Ok(request) => match source_id {
                Err(_) => source_store.search_all_sources(document_id, request, search_limits),
                Ok(source_id) => match await_symlink_consent(
                    source_store,
                    document_id,
                    &source_id,
                    relative,
                    "search_files",
                    events,
                )
                .await
                {
                    Some(refusal) => refusal,
                    None => {
                        source_store.search_files(document_id, &source_id, request, search_limits)
                    }
                },
            },
            Err(error) => refusal("search_files", error),
        },
        ("file_read", Ok(source_id)) => match file_read_range(call) {
            Ok(range) => match await_symlink_consent(
                source_store,
                document_id,
                &source_id,
                relative,
                "file_read",
                events,
            )
            .await
            {
                Some(refusal) => refusal,
                None => source_store.file_read(document_id, &source_id, relative, range),
            },
            Err(error) => refusal("file_read", error),
        },
        ("line_count", Ok(source_id)) => match await_symlink_consent(
            source_store,
            document_id,
            &source_id,
            relative,
            "line_count",
            events,
        )
        .await
        {
            Some(refusal) => refusal,
            None => source_store.line_count(document_id, &source_id, relative),
        },
        (operation, Err(error)) => refusal(operation, error),
        (operation, Ok(_)) => unreachable!("{operation} is not a source read"),
    };
    let _ = events.send(json!({ "type": "source_access", "access": access.disclosure }));
    SourceAnswer::Answered(access.result_text)
}

/// DET-PAP-156: `get_outline`/`read_element` aimed at a referenced document.
/// Reading is what the capability gates (DD-112).
fn reference_read(
    read_tools: bool,
    sources: Sources<'_>,
    events: &UnboundedSender<Value>,
    call: &ToolCall,
) -> String {
    if !read_tools {
        return NO_READING.into();
    }
    let Some((source_store, document_id, _)) = sources else {
        return NO_STORE.into();
    };
    let Some(source_id) = named_source(call) else {
        return "error: missing string argument 'source_id'".into();
    };
    let access = if call.name == "get_outline" {
        Some(source_store.reference_outline_after(
            document_id,
            source_id,
            call.arguments.get("after").and_then(|value| value.as_str()),
        ))
    } else {
        arg_str(call, "id").ok().map(|id| {
            source_store.reference_element_at(
                document_id,
                source_id,
                &id,
                call.arguments
                    .get("offset")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0) as usize,
            )
        })
    };
    match access {
        Some(access) => {
            let _ = events.send(json!({
                "type": "source_access",
                "access": access.disclosure,
            }));
            access.result_text
        }
        None => "error: missing string argument 'id'".to_string(),
    }
}

/// DET-PAP-156: a fragment carrying image handles may name bytes a
/// *reference* holds; resolve those bodies live, at apply time (DD-097), only
/// when a write needs them.
pub(super) fn reference_bodies(call: &ToolCall, sources: Sources<'_>) -> Vec<String> {
    let carries_handles = is_write_tool(&call.name)
        && call
            .arguments
            .get("html")
            .and_then(|value| value.as_str())
            .is_some_and(crate::doc_images::has_placeholder);
    if !carries_handles {
        return Vec::new();
    }
    sources
        .map(|(store, document_id, _)| store.referenced_bodies(document_id))
        .unwrap_or_default()
}

/// REQ-PAP-077 / REQ-PAP-383 (issues #951, #1960): verify that a proposed
/// working body keeps every inherited author-locked element intact.
pub(super) fn check_inherited_locks(
    working: &str,
    candidate: &str,
    inherited_locks: &[crate::reader_access::InheritedLock],
) -> Result<(), String> {
    if inherited_locks.is_empty() {
        return Ok(());
    }
    let anchored =
        crate::tools::anchor_preserving(&tools::strip(working), &tools::strip(candidate));
    crate::reader_access::verify_inherited_locks(&anchored, inherited_locks)
        .map(|_| ())
        .map_err(|reason| {
        format!(
            "error: {reason} Leave the locked elements intact and edit only unprotected parts, then explain this restriction to the user."
        )
    })
}

/// A dispatched outcome lands: a new body replaces the working copy and is
/// shown on the canvas; the result text goes back to the caller.
pub(super) fn commit(
    outcome: ToolOutcome,
    working: &mut String,
    inherited_locks: &[crate::reader_access::InheritedLock],
    events: &UnboundedSender<Value>,
) -> String {
    if let Some(new_body) = outcome.new_body {
        if let Err(err_text) = check_inherited_locks(working, &new_body, inherited_locks) {
            return err_text;
        }
        *working = new_body;
        let _ = events.send(json!({ "type": "canvas", "body_html": tools::strip(working) }));
    }
    outcome.result_text
}

/// DET-PAP-443: an element edit (`SCRIPT_EDITS`) on the working copy, exactly
/// as the loop's write path applies the same direct call.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_edit(
    call: &ToolCall,
    working: &mut String,
    initial_body: &str,
    sources: Sources<'_>,
    strict: bool,
    history: &[ChatTurn],
    components: &[Component],
    plugins: &PluginAuthoringSnapshot,
    events: &UnboundedSender<Value>,
) -> String {
    let inherited_locks = sources
        .map(|(store, id, _)| store.inherited_locks(id))
        .unwrap_or_default();
    if call.name == "cut_and_paste" {
        return run_cut_and_paste_guarded(call, working, strict, &inherited_locks, events);
    }
    let bodies = reference_bodies(call, sources);
    let outcome = dispatch_with_images(
        call,
        working,
        initial_body,
        &bodies,
        strict,
        history,
        components,
        plugins,
    );
    commit(outcome, working, &inherited_locks, events)
}
