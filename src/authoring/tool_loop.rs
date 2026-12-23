//! Provider-neutral authoring loop policy and basic execution.

use super::*;

pub struct ToolLoopResult {
    pub body: String,
    pub reply: String,
    /// True if the model called at least one editing tool this turn (whether or
    /// not it succeeded). Lets the caller tell an honest "I updated it" from a
    /// misleading claim on an unchanged document.
    pub write_attempted: bool,
    /// True when at least one editing tool was refused due to inherited
    /// author locks (`CLONE_LOCKED_REASON`), so the reply explaining the lock
    /// survives the generic unapplied-edit override.
    pub locked_refused: bool,
    /// True when the state-aware watchdog ended the loop. Its reply is already
    /// an honest changed/unchanged verdict and must survive the generic guard.
    pub watchdog_stopped: bool,
    /// DET-PAP-061: which regions this turn changed, derived from the annotated
    /// trees before ids are stripped. Empty when nothing was committed.
    pub changes: tools::ChangeSet,
    /// DET-PAP-095: what this turn cost, accumulated over every model call it
    /// completed — including the opening call the caller made and the
    /// watchdog's explanation call.
    pub usage: TurnUsage,
    /// DET-PAP-302: per-call observations for durable document accounting.
    pub usage_calls: Vec<(String, Option<TokenUsage>)>,
    /// DET-PAP-157 (DD-122): the design the turn chose through `apply_design`,
    /// committed by the caller together with the body — never written mid-turn.
    pub design: Option<String>,
    /// Issue #1443 / DET-PAP-367 (DD-174): the title the turn chose through
    /// `rename_document`, written by the caller after the body commit.
    pub title: Option<String>,
    /// Issue #1533 / DET-PAP-409 (DD-196): the state operations the turn
    /// recorded through `set_document_state`, written by the caller after the
    /// body against the stored state. Empty for every other turn.
    pub(crate) state_operations: Vec<crate::document_state::StateOperation>,
    /// Issue #2372 / REQ-PAP-470 / DET-PAP-494: request to create a new document
    /// and inject a starting prompt, committed when the turn finishes cleanly.
    pub created_document: Option<CreatedDocumentRequest>,
    /// Issue #2380 / REQ-PAP-471 / DET-PAP-495: validated request to attach
    /// existing library sources to the current document at turn completion.
    pub attached_sources: Option<AttachLibrarySourcesRequest>,
    /// Issue #2380 / REQ-PAP-471 / DET-PAP-495: validated request to open or
    /// delegate work to an existing document at turn completion.
    pub opened_document: Option<OpenDocumentRequest>,
    /// Issue #2380 / REQ-PAP-471 / DET-PAP-495: normalized refusal reason
    /// (`"busy"`, `"read_only"`, `"unavailable"`) when `open_document` was
    /// refused inside the tool loop, so its explanation survives the generic
    /// unapplied-edit override and surfaces a localized notice.
    pub open_document_refused_reason: Option<&'static str>,
    /// Issue #2431 / REQ-PAP-467 / DET-PAP-491: true when `create_version`
    /// asked to sign and freeze the document after this turn commits.
    pub create_version_requested: bool,
    /// Issue #2431 / REQ-PAP-467 / DET-PAP-491: populated with the existing
    /// version number when `create_version` found no unpublished changes.
    pub create_version_unchanged: Option<u64>,
    /// DET-PAP-020 4a (DD-132): the turn stopped on a failed model call after
    /// work had already landed. The edits below are real and are committed;
    /// the reply says the answer stopped early. False for every ordinary
    /// outcome, including a watchdog stop, which has its own honest verdict.
    pub interrupted: bool,
    /// A provider request completed and then failed a local check. The reply
    /// is the error, and `usage` / `usage_calls` still hold stated costs.
    pub failed: Option<String>,
    /// DET-PAP-231: `configuration` for local schema failures, otherwise `model`.
    pub failed_cause: Option<String>,
    /// REQ-PAP-402 / DET-PAP-403: the failure in `failed` was temporary, so
    /// the author may simply try the instruction again.
    pub failed_retryable: bool,
    /// DET-PAP-302 / DET-PAP-440 (issue #2305): per-call tool observations
    /// (direct and nested via `run_script`) for identity usage counters.
    pub tool_observations: Vec<crate::document_store::usage::ToolCallObservation>,
    /// DET-PAP-302 / DET-PAP-440 (issue #2305): completed or failed `run_script`
    /// runs captured during this turn for Settings → Usage inspection.
    pub code_mode_runs: Vec<super::script_bridge::CodeModeRunDraft>,
}

/// DET-PAP-061: compare the pre-turn and committed annotated trees. Derivation
/// happens here, at the commit boundary, because [`tools::strip`] removes the
/// ids the comparison depends on.
pub(crate) fn changes_for(initial_body: &str, working: &str) -> tools::ChangeSet {
    tools::derive_change_targets(&tools::annotate(initial_body), working)
}

pub(crate) fn is_write_tool(name: &str) -> bool {
    live_document_mutation_effect(name) && name != "submit_changes"
}

/// REQ-PAP-020 / DET-PAP-020: classify live-document mutation by effect.
pub(crate) fn live_document_mutation_effect(name: &str) -> bool {
    matches!(
        name,
        "replace_element"
            | "edit_script"
            | "insert_before"
            | "insert_after"
            | "append_child"
            | "append_document"
            | "delete_element"
            | "replace_document"
            | "insert_image"
            | "insert_image_from_url"
            | "generate_illustration"
            | "cut_and_paste"
            | "apply_design"
            | "rename_document"
            | "create_document"
            | "create_version"
            | "attach_library_source"
            | "open_document"
            | "set_reader_access"
            | "set_document_state"
            | "submit_changes"
            | "edit_content"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoopGuardReason {
    SourceRecovery,
}

impl LoopGuardReason {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::SourceRecovery => "source_recovery",
        }
    }

    pub(crate) fn setting(self) -> &'static str {
        match self {
            Self::SourceRecovery => "source_recovery",
        }
    }

    pub(crate) fn limit(self, _config: ToolLoopConfig) -> usize {
        match self {
            Self::SourceRecovery => SOURCE_RECOVERY_EPISODES,
        }
    }
}

/// DET-PAP-300: one episode allows a first failure plus one correction; three
/// episodes per turn stop invented-id evasion.
const SOURCE_RECOVERY_EPISODES: usize = 3;
const SOURCE_FAILURES_PER_EPISODE: usize = 2;

pub(crate) fn is_source_tool(call: &crate::llm::ToolCall) -> bool {
    matches!(
        call.name.as_str(),
        "list_directory"
            | "file_read"
            | "line_count"
            | "search_files"
            | "upload_file"
            | "view_image"
    ) || call
        .arguments
        .get("source_id")
        .and_then(|value| value.as_str())
        .is_some()
}

pub(crate) struct ToolLoopMonitor {
    source_episode_open: bool,
    source_episode_failures: usize,
    source_episodes: usize,
}

impl ToolLoopMonitor {
    pub(crate) fn new(_config: ToolLoopConfig) -> Self {
        Self {
            source_episode_open: false,
            source_episode_failures: 0,
            source_episodes: 0,
        }
    }

    /// DET-PAP-300: track equivalent source failures across changing tools/args.
    pub(crate) fn note_source_outcome(
        &mut self,
        call: &crate::llm::ToolCall,
        success: bool,
    ) -> Option<LoopGuardReason> {
        if !is_source_tool(call) {
            return None;
        }
        if success {
            if self.source_episode_open {
                self.source_episode_open = false;
                self.source_episode_failures = 0;
            }
            return None;
        }
        if !self.source_episode_open {
            if self.source_episodes >= SOURCE_RECOVERY_EPISODES {
                return Some(LoopGuardReason::SourceRecovery);
            }
            self.source_episode_open = true;
            self.source_episodes += 1;
            self.source_episode_failures = 1;
            return None;
        }
        self.source_episode_failures += 1;
        if self.source_episode_failures >= SOURCE_FAILURES_PER_EPISODE {
            self.source_episode_open = false;
            self.source_episode_failures = 0;
            if self.source_episodes >= SOURCE_RECOVERY_EPISODES {
                return Some(LoopGuardReason::SourceRecovery);
            }
        }
        None
    }

    pub(crate) fn source_recovery_attempts(&self) -> usize {
        self.source_episodes
    }
}

/// Stable ordering makes semantically identical JSON arguments compare equal
/// even when a provider changes object-key order between rounds.
fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut fields = map.iter().collect::<Vec<_>>();
            fields.sort_by_key(|(key, _)| *key);
            format!(
                "{{{}}}",
                fields
                    .into_iter()
                    .map(|(key, value)| format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap(),
                        canonical_json(value)
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        serde_json::Value::Array(items) => {
            format!(
                "[{}]",
                items
                    .iter()
                    .map(canonical_json)
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        _ => value.to_string(),
    }
}

/// The watchdog's extra ask: why did you loop? It is a real model call and its
/// cost is returned alongside the explanation (DET-PAP-095) — but only when the
/// call actually answered. A call that timed out or failed is not accounted
/// for: Papyrus was never told what it cost and will not invent a figure.
pub(crate) async fn model_loop_explanation(
    llm: &dyn LlmClient,
    setting: &str,
    limit: usize,
    call: Option<&ToolCall>,
    result: Option<&str>,
) -> (Option<String>, Option<Option<TokenUsage>>) {
    let call_summary = call.map_or_else(
        || "No single tool call triggered this guard.".to_string(),
        |call| {
            format!(
                "Last tool call: {} {}.",
                call.name,
                canonical_json(&call.arguments)
            )
        },
    );
    let result_summary = result
        .map(|text| {
            format!(
                " Tool result: {}",
                text.chars().take(500).collect::<String>()
            )
        })
        .unwrap_or_default();
    let prompt = format!(
        "Papyrus stopped your tool loop at tool_loop.{setting}: {limit}. {call_summary}{result_summary} In one or two concise sentences, explain why your approach may have repeated or made no progress and what the user can try. Do not call tools and do not claim the document changed."
    );
    let request = llm.chat_tools(
        vec![
            ToolMessage::System(
                "Explain a stopped tool loop briefly and honestly. No tools are available.".into(),
            ),
            ToolMessage::User(prompt),
        ],
        &[],
    );
    match tokio::time::timeout(crate::llm::GENERATION_TIMEOUT, request).await {
        Ok(Ok(step)) => {
            let explanation = match &step.response {
                ToolChatResponse::Message(text) if !text.trim().is_empty() => {
                    Some(text.trim().to_string())
                }
                _ => None,
            };
            // The call answered, so it is accounted for even when its text was
            // unusable — the tokens were spent either way.
            (explanation, Some(step.usage))
        }
        _ => (None, None),
    }
}

pub(crate) fn watchdog_user_message(
    _reason: LoopGuardReason,
    _setting: &str,
    _limit: usize,
    changed: bool,
) -> String {
    let outcome = if changed {
        "What changed so far is saved — please check the document and ask me to continue if needed."
    } else {
        "The document is unchanged — please try rephrasing the request."
    };
    format!(
        "I stopped because the same source could not be reached after a few corrections. {outcome} Attach the source in this chat if you want me to read it."
    )
}

// The watchdog needs the complete request-local loop state at one explicit
// boundary; grouping it would obscure which values are captured at exit.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn monitored_exit(
    llm: &dyn LlmClient,
    working: &str,
    initial_body: &str,
    content_changed: bool,
    write_attempted: bool,
    reason: LoopGuardReason,
    config: ToolLoopConfig,
    call: Option<&ToolCall>,
    result: Option<&str>,
    events: &UnboundedSender<serde_json::Value>,
    mut usage: TurnUsage,
    mut usage_calls: Vec<(String, Option<TokenUsage>)>,
    design: Option<String>,
) -> ToolLoopResult {
    let body = tools::strip(working);
    let changed = content_changed || body != initial_body;
    let setting = reason.setting();
    let limit = reason.limit(config);
    let mut message = watchdog_user_message(reason, setting, limit, changed);
    let (explanation, explanation_usage) =
        model_loop_explanation(llm, setting, limit, call, result).await;
    if let Some(spent) = explanation_usage {
        usage.record(spent.clone());
        record_usage_call(&mut usage_calls, crate::llm::mint_usage_call_id(), spent);
    }
    if let Some(explanation) = explanation {
        message.push_str("\n\nModel's explanation: ");
        message.push_str(&explanation);
    }
    let _ = events.send(json!({
        "type": "loop_watchdog",
        "reason": reason.code(),
        "changed": changed,
        "setting": setting,
        "limit": limit,
    }));
    if crate::debug_enabled() {
        eprintln!(
            "[papyrus-debug] run_tool_loop: watchdog stopped loop reason={} changed={changed}",
            reason.code()
        );
    }
    ToolLoopResult {
        changes: changes_for(initial_body, working),
        body,
        reply: message,
        write_attempted,
        locked_refused: false,
        watchdog_stopped: true,
        usage,
        usage_calls,
        design,
        title: None,
        state_operations: Vec::new(),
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
        tool_observations: Vec::new(),
        code_mode_runs: Vec::new(),
    }
}

pub(crate) fn record_usage_call(
    calls: &mut Vec<(String, Option<TokenUsage>)>,
    call_id: String,
    spent: Option<TokenUsage>,
) {
    if let Some(existing) = calls.iter_mut().find(|(id, _)| *id == call_id) {
        existing.1 = spent;
    } else {
        calls.push((call_id, spent));
    }
}

/// DET-PAP-020: drive the model's tool calls against a working copy of the
/// document until it returns a final message or an actual error
/// (REQ-PAP-352). `tool` and `canvas` events are emitted through `events` as
/// they happen, so the caller can stream them. Persistence is the caller's job.
/// The honest marker left where a completed tool exchange was elided
/// (DET-PAP-020 3c). One note replaces each elided exchange.
pub(crate) const ELISION_NOTE: &str = "Earlier tool steps and their results were removed \
    to keep this request small; the document's current state is what later \
    reads show.";

/// Approximate request cost of one message, in characters. Precision does not
/// matter here — the bound is a coarse budget, not a token count.
pub(crate) fn message_chars(message: &ToolMessage) -> usize {
    match message {
        ToolMessage::System(text) | ToolMessage::User(text) | ToolMessage::Assistant(text) => {
            text.len()
        }
        ToolMessage::AssistantToolCalls(calls) => calls
            .iter()
            .map(|call| call.id.len() + call.name.len() + call.arguments.to_string().len())
            .sum(),
        ToolMessage::ToolResult {
            call_id,
            name,
            content,
        } => call_id.len() + name.len() + content.len(),
        ToolMessage::FileResult {
            call_id,
            name,
            content,
            file,
        } => call_id.len() + name.len() + content.len() + file.name.len(),
    }
}

pub(crate) fn messages_total_chars(messages: &[ToolMessage]) -> usize {
    messages.iter().map(message_chars).sum()
}

/// Target prompt-token ceiling leaving headroom for generation and thinking
/// (15% of live context or 32,768 tokens, whichever leaves more room, and at least 1,024 tokens).
pub(crate) fn live_context_target_tokens(context_window: u64) -> u64 {
    let pct_85 = context_window.saturating_mul(85) / 100;
    let minus_32k = context_window.saturating_sub(32_768);
    let max_safe = context_window.saturating_sub(1024).max(1);
    pct_85.max(minus_32k).min(max_safe)
}

/// DET-PAP-020 3c (issue #2156): choose the character budget passed to
/// `elide_oldest_exchanges`. When `configured_max_request_chars > 0`, that
/// explicit override applies; otherwise (`0`), elision stays disabled (`0`)
/// until estimated prompt tokens approach `live_context_window`, preserving the
/// engine's KV-cache prefix.
pub(crate) fn effective_request_char_budget(
    configured_max_request_chars: usize,
    live_context_window: Option<u64>,
    last_prompt_tokens: Option<u64>,
    current_messages_chars: usize,
    last_messages_chars: usize,
) -> usize {
    if configured_max_request_chars > 0 {
        return configured_max_request_chars;
    }
    let Some(ctx) = live_context_window.filter(|&n| n > 0) else {
        return 0;
    };
    let target_tokens = live_context_target_tokens(ctx);
    let estimated_tokens = match last_prompt_tokens.filter(|&pt| pt > 0) {
        Some(pt) if last_messages_chars > 0 => {
            if current_messages_chars >= last_messages_chars {
                pt.saturating_add(
                    ((current_messages_chars - last_messages_chars) as u64).div_ceil(3),
                )
            } else {
                let delta_tokens =
                    ((last_messages_chars - current_messages_chars) as u64).div_ceil(4);
                pt.saturating_sub(delta_tokens)
            }
        }
        _ => (current_messages_chars as u64).div_ceil(3),
    };
    if estimated_tokens <= target_tokens {
        return 0;
    }
    let excess_chars = usize::try_from(estimated_tokens.saturating_sub(target_tokens))
        .unwrap_or(usize::MAX)
        .saturating_mul(3);
    current_messages_chars.saturating_sub(excess_chars).max(1)
}

/// Target character budget after `llama-server` rejects a prompt with
/// `LlmError::ContextOverflow`.
pub(crate) fn overflow_recovery_char_budget(
    current_messages_chars: usize,
    prompt_tokens: Option<u64>,
    context_window: Option<u64>,
) -> usize {
    match (
        prompt_tokens.filter(|&p| p > 0),
        context_window.filter(|&c| c > 0),
    ) {
        (Some(prompt), Some(window)) => {
            let target_tokens = live_context_target_tokens(window);
            let excess_tokens = prompt.saturating_sub(target_tokens).max(1024);
            let shed_chars = usize::try_from(excess_tokens)
                .unwrap_or(usize::MAX)
                .saturating_mul(4);
            current_messages_chars.saturating_sub(shed_chars).max(1)
        }
        _ => (current_messages_chars / 2).max(1),
    }
}

/// DET-PAP-020 3c (REQ-PAP-021, issue #346): keep the conversation the loop
/// resends under `max_request_chars` by eliding whole completed tool
/// exchanges — an `AssistantToolCalls` together with every one of its
/// results — oldest first, each replaced by one [`ELISION_NOTE`]. Whole
/// exchanges only, so no provider ever sees a call id without its results or
/// a result without its call. `System` and `User` messages and the newest
/// exchange are never touched; a request still over the bound once every
/// elidable exchange is gone proceeds unchanged. Zero disables the bound.
pub(crate) fn elide_oldest_exchanges(messages: &mut Vec<ToolMessage>, max_request_chars: usize) {
    if max_request_chars == 0 {
        return;
    }
    let mut total: usize = messages.iter().map(message_chars).sum();
    if total <= max_request_chars {
        return;
    }
    // Exchange spans: each AssistantToolCalls plus its contiguous results.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut index = 0;
    while index < messages.len() {
        if matches!(messages[index], ToolMessage::AssistantToolCalls(_)) {
            let mut end = index + 1;
            while end < messages.len()
                && matches!(
                    messages[end],
                    ToolMessage::ToolResult { .. } | ToolMessage::FileResult { .. }
                )
            {
                end += 1;
            }
            spans.push((index, end));
            index = end;
        } else {
            index += 1;
        }
    }
    let Some(elidable) = spans.len().checked_sub(1).filter(|n| *n > 0) else {
        // Zero or one exchange: the newest is protected, nothing to elide.
        return;
    };
    let mut elide: Vec<(usize, usize)> = Vec::new();
    for &(start, end) in &spans[..elidable] {
        let span_chars: usize = messages[start..end].iter().map(message_chars).sum();
        elide.push((start, end));
        // A span is a subset of the summed whole, so this cannot underflow.
        total = total - span_chars + ELISION_NOTE.len();
        if total <= max_request_chars {
            break;
        }
    }
    // Replace back-to-front so earlier spans' indices stay valid.
    for &(start, end) in elide.iter().rev() {
        messages.splice(start..end, [ToolMessage::Assistant(ELISION_NOTE.into())]);
    }
}

// This is the orchestration boundary shared by every provider. Keep its
// explicit dependencies visible until the authoring service is decomposed.
#[allow(clippy::too_many_arguments)]
pub async fn run_tool_loop(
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
) -> Result<ToolLoopResult, LlmError> {
    run_tool_loop_with_sources(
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
        None,
        false,
        None,
        None,
        None,
        None,
        true,
        None,
    )
    .await
}
