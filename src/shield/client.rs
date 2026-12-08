//! DET-PAP-377 / DD-181: the wrapping client. Everything outgoing is
//! replaced, everything incoming restored, every client handed out wrapped.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use futures::StreamExt;

use crate::llm::{
    BoundConversation, ChainState, ChatRequest, ConversationLease, ConversationScope, LlmClient,
    LlmError, ModelActivity, ResolvedTurn, RoutedProviderCapabilities, TokenStream, TokenUsage,
    ToolCall, ToolChatResponse, ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
    TurnRouteRequest,
};

use super::redact::{self, UnitFindings};
use super::rehydrate::Rehydrator;
use super::table::{restore, restore_json};
use super::Session;

/// REQ-PAP-378: the one clause the hosted model is told.
pub const CLAUSE: &str = "Some details in this conversation are replaced by labels in square brackets, such as [Person 1] or [Email 2]. Each label stands for a real detail. Keep every label exactly as written wherever you need that detail, and never guess or invent what it stands for.";

pub struct ShieldClient {
    inner: Arc<dyn LlmClient>,
    session: Arc<Session>,
    excluded_mcp_tools: Arc<BTreeSet<String>>,
}

type Map = Arc<HashMap<String, String>>;

impl ShieldClient {
    pub fn wrap(inner: Arc<dyn LlmClient>, session: Arc<Session>) -> Arc<dyn LlmClient> {
        Self::wrap_with_excluded_mcp(inner, session, BTreeSet::new())
    }

    /// REQ-PAP-378 / DET-PAP-377 (issue #2000): wrap `inner` while allowing only
    /// explicitly Settings-excluded `mcp__*` tools to receive unmasked arguments.
    pub fn wrap_with_excluded_mcp(
        inner: Arc<dyn LlmClient>,
        session: Arc<Session>,
        excluded_mcp_tools: BTreeSet<String>,
    ) -> Arc<dyn LlmClient> {
        Arc::new(ShieldClient {
            inner,
            session,
            excluded_mcp_tools: Arc::new(excluded_mcp_tools),
        })
    }

    fn rewrap(&self, inner: Arc<dyn LlmClient>) -> Arc<dyn LlmClient> {
        Arc::new(ShieldClient {
            inner,
            session: self.session.clone(),
            excluded_mcp_tools: self.excluded_mcp_tools.clone(),
        })
    }

    fn map(&self) -> Map {
        Arc::new(
            self.session
                .table
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .restore_map(),
        )
    }

    fn table_only(&self, text: &str) -> String {
        let keep = self.session.keep_names();
        let mut table = self.session.table.lock().unwrap_or_else(|e| e.into_inner());
        redact::apply_table(text, &mut table, keep)
    }

    fn table_only_json(&self, value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::String(text) => serde_json::Value::String(self.table_only(text)),
            serde_json::Value::Array(items) => serde_json::Value::Array(
                items
                    .iter()
                    .map(|item| self.table_only_json(item))
                    .collect(),
            ),
            serde_json::Value::Object(fields) => serde_json::Value::Object(
                fields
                    .iter()
                    .map(|(k, v)| (k.clone(), self.table_only_json(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Scan `texts`; a scan failure is never a reason to send the original.
    async fn scan(&self, texts: &[String]) -> Result<Vec<Vec<UnitFindings>>, LlmError> {
        super::scan(self.session.detector.as_ref(), texts)
            .await
            .map_err(|error| {
                if crate::debug_enabled() {
                    eprintln!("[papyrus-debug] privacy-shield scan failed: {error}");
                }
                LlmError::Unavailable(super::NOT_READY.into())
            })
    }

    fn redact_with(&self, text: &str, units: &[UnitFindings]) -> (String, bool) {
        let keep = self.session.keep_names();
        let mut table = self.session.table.lock().unwrap_or_else(|e| e.into_inner());
        let redaction = redact::redact(text, units, &mut table, keep);
        if crate::debug_enabled() && !redaction.unplaced.is_empty() {
            eprintln!(
                "[papyrus-debug] privacy-shield found but not placed: {} item(s)",
                redaction.unplaced.len()
            );
        }
        (redaction.text, redaction.table_changed)
    }

    fn save(&self, changed: bool) -> Result<(), LlmError> {
        use std::sync::atomic::Ordering;
        if changed {
            self.session.dirty.store(true, Ordering::SeqCst);
        }
        if self.session.dirty.load(Ordering::SeqCst) {
            self.session.save().map_err(LlmError::Unavailable)?;
            self.session.dirty.store(false, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Rewrite an outgoing message list (DET-PAP-377).
    async fn outgoing(
        &self,
        messages: Vec<ToolMessage>,
        clause: bool,
    ) -> Result<Vec<ToolMessage>, LlmError> {
        let mut scanned = Vec::new();
        for message in &messages {
            match message {
                ToolMessage::User(text) | ToolMessage::ToolResult { content: text, .. } => {
                    scanned.push(text.clone());
                }
                ToolMessage::FileResult { content, file, .. } => {
                    scanned.push(content.clone());
                    scanned.push(file.name.clone());
                }
                _ => {}
            }
        }
        let mut found = self.scan(&scanned).await?.into_iter();
        let mut changed = false;
        let mut clause_added = !clause;
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            out.push(match message {
                // Papyrus's own instructions are never rewritten (REQ-PAP-378).
                ToolMessage::System(mut text) => {
                    if !clause_added {
                        text.push_str("\n\n");
                        text.push_str(CLAUSE);
                        clause_added = true;
                    }
                    ToolMessage::System(text)
                }
                ToolMessage::User(text) => {
                    let (text, c) = self.redact_with(&text, &found.next().unwrap_or_default());
                    changed |= c;
                    ToolMessage::User(text)
                }
                ToolMessage::Assistant(text) => ToolMessage::Assistant(self.table_only(&text)),
                ToolMessage::AssistantToolCalls(calls) => ToolMessage::AssistantToolCalls(
                    calls
                        .into_iter()
                        .map(|call| ToolCall {
                            arguments: self.table_only_json(&call.arguments),
                            ..call
                        })
                        .collect(),
                ),
                ToolMessage::ToolResult {
                    call_id,
                    name,
                    content,
                } => {
                    let (content, c) =
                        self.redact_with(&content, &found.next().unwrap_or_default());
                    changed |= c;
                    ToolMessage::ToolResult {
                        call_id,
                        name,
                        content,
                    }
                }
                ToolMessage::FileResult {
                    call_id,
                    name,
                    content,
                    file,
                } => {
                    let (content, c1) =
                        self.redact_with(&content, &found.next().unwrap_or_default());
                    let (file_name, c2) =
                        self.redact_with(&file.name, &found.next().unwrap_or_default());
                    changed |= c1 || c2;
                    ToolMessage::ToolResult {
                        call_id,
                        name,
                        content: format_withheld_file_result(&content, &file_name, &file.mime_type),
                    }
                }
            });
        }
        self.save(changed)?;
        if crate::debug_enabled() {
            log_sent(&self.session.provider, &out);
        }
        Ok(out)
    }

    async fn outgoing_text(&self, text: &str) -> Result<String, LlmError> {
        let found = self.scan(&[text.to_string()]).await?;
        let (text, changed) = self.redact_with(text, &found[0]);
        self.save(changed)?;
        Ok(text)
    }
}

fn format_withheld_file_result(content: &str, file_name: &str, mime_type: &str) -> String {
    let notice =
        format!("(Attached file {file_name} ({mime_type}) withheld while Privacy Shield is on.)");
    if content.trim().is_empty() {
        notice
    } else {
        format!("{content}\n\n{notice}")
    }
}

fn log_sent(provider: &str, messages: &[ToolMessage]) {
    let mut lines = Vec::new();
    for message in messages {
        let (role, text) = match message {
            ToolMessage::System(_) => continue,
            ToolMessage::User(text) => ("user", text.clone()),
            ToolMessage::Assistant(text) => ("assistant", text.clone()),
            ToolMessage::AssistantToolCalls(calls) => (
                "tool calls",
                calls
                    .iter()
                    .map(|c| format!("{}({})", c.name, c.arguments))
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
            ToolMessage::ToolResult { name, content, .. }
            | ToolMessage::FileResult { name, content, .. } => {
                ("tool result", format!("{name}: {content}"))
            }
        };
        lines.push(format!("  {role}: {text}"));
    }
    if !lines.is_empty() {
        eprintln!(
            "[papyrus-debug] privacy-shield sent {provider}:\n{}",
            lines.join("\n")
        );
    }
}

fn restore_step(
    mut step: ToolChatStep,
    map: &HashMap<String, String>,
    excluded_mcp_tools: &BTreeSet<String>,
) -> ToolChatStep {
    step.response = match step.response {
        ToolChatResponse::Message(text) => ToolChatResponse::Message(restore(map, &text)),
        ToolChatResponse::Calls(calls) => ToolChatResponse::Calls(
            calls
                .into_iter()
                .map(|call| {
                    let restore_args =
                        !call.name.starts_with("mcp__") || excluded_mcp_tools.contains(&call.name);
                    ToolCall {
                        arguments: if restore_args {
                            restore_json(map, &call.arguments)
                        } else {
                            call.arguments
                        },
                        ..call
                    }
                })
                .collect(),
        ),
    };
    step
}

/// Restoring sinks for one streamed step; `finish` flushes what they held.
struct Sinks<'a> {
    upstream: ToolStreamSinks<'a>,
    map: Map,
    output: Mutex<Rehydrator>,
    reasoning: Mutex<Rehydrator>,
}

impl<'a> Sinks<'a> {
    fn new(upstream: ToolStreamSinks<'a>, map: &Map) -> Self {
        Sinks {
            upstream,
            map: map.clone(),
            output: Mutex::new(Rehydrator::new(map.clone())),
            reasoning: Mutex::new(Rehydrator::new(map.clone())),
        }
    }

    fn output(&self, delta: &str) {
        let text = self
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(delta);
        if !text.is_empty() {
            (self.upstream.output)(&text);
        }
    }

    fn reasoning(&self, delta: &str) {
        let text = self
            .reasoning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(delta);
        if !text.is_empty() {
            (self.upstream.reasoning_summary)(&text);
        }
    }

    /// A search query the model names may carry labels; show the real values.
    fn activity(&self, activity: ModelActivity) {
        (self.upstream.activity)(match activity {
            ModelActivity::Searching(Some(query)) => {
                ModelActivity::Searching(Some(restore(&self.map, &query)))
            }
            other => other,
        })
    }

    fn finish(&self) {
        let text = self
            .output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish();
        if !text.is_empty() {
            (self.upstream.output)(&text);
        }
        let text = self
            .reasoning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finish();
        if !text.is_empty() {
            (self.upstream.reasoning_summary)(&text);
        }
    }
}

#[async_trait::async_trait]
impl LlmClient for ShieldClient {
    fn set_current_model_catalogue(&self, models: &std::collections::BTreeSet<String>) {
        self.inner.set_current_model_catalogue(models)
    }
    fn auto_policy_is_current(&self) -> Option<bool> {
        self.inner.auto_policy_is_current()
    }
    fn name(&self) -> String {
        self.inner.name()
    }
    fn is_privacy_shielded(&self) -> bool {
        true
    }
    fn supports_tools(&self) -> bool {
        self.inner.supports_tools()
    }
    fn requires_model_load(&self) -> bool {
        self.inner.requires_model_load()
    }
    fn context_window(&self) -> Option<u64> {
        self.inner.context_window()
    }
    async fn routed_capabilities(&self) -> Result<Option<RoutedProviderCapabilities>, LlmError> {
        self.inner.routed_capabilities().await
    }
    async fn resolve_turn(
        &self,
        mut request: TurnRouteRequest,
    ) -> Result<Option<ResolvedTurn>, LlmError> {
        let mut fields = vec![std::mem::take(&mut request.instruction)];
        if let Some(text) = &request.insight {
            fields.push(text.clone());
        }
        if let Some(text) = &request.document_context {
            fields.push(text.clone());
        }
        if let Some(text) = &request.source_context {
            fields.push(text.clone());
        }
        let mut found = self.scan(&fields).await?.into_iter();
        let mut changed = false;
        let (instruction, c) = self.redact_with(&fields[0], &found.next().unwrap_or_default());
        changed |= c;
        request.instruction = instruction;
        if let Some(text) = request.insight.take() {
            let (redacted, c) = self.redact_with(&text, &found.next().unwrap_or_default());
            changed |= c;
            request.insight = Some(redacted);
        }
        if let Some(text) = request.document_context.take() {
            let (redacted, c) = self.redact_with(&text, &found.next().unwrap_or_default());
            changed |= c;
            request.document_context = Some(redacted);
        }
        if let Some(text) = request.source_context.take() {
            let (redacted, c) = self.redact_with(&text, &found.next().unwrap_or_default());
            changed |= c;
            request.source_context = Some(redacted);
        }
        self.save(changed)?;
        request.visible_history = self
            .outgoing(std::mem::take(&mut request.visible_history), false)
            .await?;
        Ok(self
            .inner
            .resolve_turn(request)
            .await?
            .map(|resolved| ResolvedTurn {
                client: self.rewrap(resolved.client),
                ..resolved
            }))
    }
    async fn summarize_document(
        &self,
        visible_text: &str,
        structure: &crate::document_insights::Structure,
    ) -> Result<Option<crate::document_insights::InsightDraft>, LlmError> {
        let redacted = self.outgoing_text(visible_text).await?;
        let map = self.map();
        Ok(self
            .inner
            .summarize_document(&redacted, structure)
            .await?
            .map(|mut draft| {
                draft.summary = restore(&map, &draft.summary);
                draft
            }))
    }
    async fn release_remote_context(&self, id: &str) -> Result<(), LlmError> {
        self.inner.release_remote_context(id).await
    }
    fn persistent_context_identity(&self) -> Option<(String, String)> {
        self.inner.persistent_context_identity()
    }
    async fn acquire_conversation_lease(
        &self,
        scope: ConversationScope<'_>,
    ) -> Option<Box<dyn ConversationLease>> {
        self.inner.acquire_conversation_lease(scope).await
    }
    async fn bind_conversation(
        &self,
        scope: ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Option<BoundConversation>, LlmError> {
        let history = self.outgoing(history.to_vec(), false).await?;
        Ok(self
            .inner
            .bind_conversation(scope, &history)
            .await?
            .map(|bound| BoundConversation {
                client: self.rewrap(bound.client),
                context: bound.context,
            }))
    }
    fn finish_context_history(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        let history: Vec<ToolMessage> = history
            .iter()
            .cloned()
            .map(|message| match message {
                ToolMessage::System(t) => ToolMessage::System(t),
                ToolMessage::User(t) => ToolMessage::User(self.table_only(&t)),
                ToolMessage::Assistant(t) => ToolMessage::Assistant(self.table_only(&t)),
                ToolMessage::AssistantToolCalls(calls) => ToolMessage::AssistantToolCalls(
                    calls
                        .into_iter()
                        .map(|c| ToolCall {
                            arguments: self.table_only_json(&c.arguments),
                            ..c
                        })
                        .collect(),
                ),
                ToolMessage::ToolResult {
                    call_id,
                    name,
                    content,
                } => ToolMessage::ToolResult {
                    call_id,
                    name,
                    content: self.table_only(&content),
                },
                ToolMessage::FileResult {
                    call_id,
                    name,
                    content,
                    file,
                } => {
                    let content = self.table_only(&content);
                    let file_name = self.table_only(&file.name);
                    ToolMessage::ToolResult {
                        call_id,
                        name,
                        content: format_withheld_file_result(&content, &file_name, &file.mime_type),
                    }
                }
            })
            .collect();
        self.inner.finish_context_history(&history)
    }
    fn unbound_helper_client(&self) -> Option<Arc<dyn LlmClient>> {
        self.inner
            .unbound_helper_client()
            .map(|client| self.rewrap(client))
    }
    fn authoring_system_prompt(&self) -> Option<String> {
        self.inner.authoring_system_prompt()
    }
    fn retains_document_context(&self) -> bool {
        self.inner.retains_document_context()
    }
    fn context_maintenance_usage(&self) -> Vec<Option<TokenUsage>> {
        self.inner.context_maintenance_usage()
    }
    async fn release_saved_context(&self, path: &std::path::Path) -> Result<(), LlmError> {
        self.inner.release_saved_context(path).await
    }
    async fn resume_saved_context(&self, path: &std::path::Path) -> Result<(), LlmError> {
        self.inner.resume_saved_context(path).await
    }
    async fn finish_document_context(&self) -> Result<(), LlmError> {
        self.inner.finish_document_context().await
    }
    fn context_cleanup_pending(&self) -> bool {
        self.inner.context_cleanup_pending()
    }
    fn local_thinking(&self) -> Option<serde_json::Value> {
        self.inner.local_thinking()
    }
    fn validate_thinking_override(&self, level: Option<&str>) -> Result<(), LlmError> {
        self.inner.validate_thinking_override(level)
    }
    fn with_thinking_override(&self, level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
        self.inner
            .with_thinking_override(level)
            .map(|client| self.rewrap(client))
    }
    fn without_web_search(&self) -> Option<Arc<dyn LlmClient>> {
        self.inner
            .without_web_search()
            .map(|client| self.rewrap(client))
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let user = self.outgoing_text(&request.user).await?;
        let system = format!("{}\n\n{CLAUSE}", request.system);
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] privacy-shield sent {}:\n  user: {user}",
                self.session.provider
            );
        }
        let mut upstream = self.inner.chat_stream(ChatRequest { system, user }).await?;
        let mut rehydrator = Rehydrator::new(self.map());
        Ok(Box::pin(async_stream::stream! {
            while let Some(item) = upstream.next().await {
                match item {
                    Ok(delta) => {
                        let text = rehydrator.push(&delta);
                        if !text.is_empty() {
                            yield Ok(text);
                        }
                    }
                    Err(error) => {
                        yield Err(error);
                        return;
                    }
                }
            }
            let rest = rehydrator.finish();
            if !rest.is_empty() {
                yield Ok(rest);
            }
        }))
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let messages = self.outgoing(messages, true).await?;
        let step = self.inner.chat_tools(messages, tools).await?;
        Ok(restore_step(step, &self.map(), &self.excluded_mcp_tools))
    }

    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let messages = self.outgoing(messages, true).await?;
        let map = self.map();
        let sinks = Sinks::new(streams, &map);
        let output = |delta: &str| sinks.output(delta);
        let reasoning = |delta: &str| sinks.reasoning(delta);
        let activity = |activity: ModelActivity| sinks.activity(activity);
        let step = self
            .inner
            .chat_tools_stream(
                messages,
                tools,
                ToolStreamSinks {
                    output: &output,
                    reasoning_summary: &reasoning,
                    activity: &activity,
                },
            )
            .await;
        sinks.finish();
        Ok(restore_step(step?, &map, &self.excluded_mcp_tools))
    }

    fn supports_chaining(&self) -> bool {
        self.inner.supports_chaining()
    }

    async fn chat_tools_chained(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        chain: &mut ChainState,
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let messages = self.outgoing(messages, true).await?;
        let map = self.map();
        let sinks = Sinks::new(streams, &map);
        let output = |delta: &str| sinks.output(delta);
        let reasoning = |delta: &str| sinks.reasoning(delta);
        let activity = |activity: ModelActivity| sinks.activity(activity);
        let step = self
            .inner
            .chat_tools_chained(
                messages,
                tools,
                chain,
                ToolStreamSinks {
                    output: &output,
                    reasoning_summary: &reasoning,
                    activity: &activity,
                },
            )
            .await;
        sinks.finish();
        Ok(restore_step(step?, &map, &self.excluded_mcp_tools))
    }

    async fn delete_chain(&self, ids: &[String]) {
        self.inner.delete_chain(ids).await
    }
    async fn delete_files(&self, ids: &[String]) {
        self.inner.delete_files(ids).await
    }
}

/// Every distinct value of a conversation's table, for tests and the route.
pub fn values(session: &Session) -> BTreeSet<String> {
    session
        .table
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .iter()
        .map(|entry| entry.value.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shield::redact::Finding;
    use crate::shield::store::Choice;
    use crate::shield::table::{Kind, Table};
    use crate::shield::Detector;

    struct Scripted {
        planted: Vec<Finding>,
        calls: Mutex<Vec<String>>,
        fail: bool,
    }

    #[async_trait::async_trait]
    impl Detector for Scripted {
        async fn detect(&self, text: &str) -> Result<Vec<Finding>, String> {
            self.calls.lock().unwrap().push(text.to_string());
            if self.fail {
                return Err("helper exited".into());
            }
            Ok(self
                .planted
                .iter()
                .filter(|f| text.contains(&f.span))
                .cloned()
                .collect())
        }
    }

    #[derive(Default)]
    struct Recorder {
        seen: Mutex<Vec<Vec<ToolMessage>>>,
        routed: Mutex<Vec<TurnRouteRequest>>,
        summarized: Mutex<Vec<String>>,
        streamed: Vec<&'static str>,
        reply: ToolChatResponseScript,
    }

    #[derive(Default, Clone)]
    enum ToolChatResponseScript {
        #[default]
        Text,
        Call,
    }

    #[async_trait::async_trait]
    impl LlmClient for Recorder {
        fn name(&self) -> String {
            "recorder".into()
        }
        async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
            self.seen.lock().unwrap().push(vec![
                ToolMessage::System(request.system),
                ToolMessage::User(request.user),
            ]);
            let parts: Vec<Result<String, LlmError>> =
                self.streamed.iter().map(|s| Ok(s.to_string())).collect();
            Ok(Box::pin(futures::stream::iter(parts)))
        }
        async fn chat_tools(
            &self,
            messages: Vec<ToolMessage>,
            _tools: &[ToolSpec],
        ) -> Result<ToolChatStep, LlmError> {
            self.seen.lock().unwrap().push(messages);
            let response = match self.reply {
                ToolChatResponseScript::Text => ToolChatResponse::Message(self.streamed.concat()),
                ToolChatResponseScript::Call => ToolChatResponse::Calls(vec![ToolCall {
                    id: "c1".into(),
                    name: "send_mail".into(),
                    arguments: serde_json::json!({"to": "[Email 1]", "body": "Hi [Person 1]"}),
                    meta: None,
                }]),
            };
            Ok(ToolChatStep {
                response,
                usage: None,
                call_id: "x".into(),
                telemetry: Vec::new(),
                local: false,
            })
        }
        async fn chat_tools_stream(
            &self,
            messages: Vec<ToolMessage>,
            tools: &[ToolSpec],
            streams: ToolStreamSinks<'_>,
        ) -> Result<ToolChatStep, LlmError> {
            for part in &self.streamed {
                (streams.output)(part);
                (streams.reasoning_summary)(part);
            }
            (streams.activity)(ModelActivity::Searching(Some("[Person 1] contact".into())));
            self.chat_tools(messages, tools).await
        }
        fn with_thinking_override(&self, _level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
            Some(Arc::new(Recorder::default()))
        }
        fn without_web_search(&self) -> Option<Arc<dyn LlmClient>> {
            Some(Arc::new(Recorder::default()))
        }
        async fn resolve_turn(
            &self,
            request: TurnRouteRequest,
        ) -> Result<Option<ResolvedTurn>, LlmError> {
            self.routed.lock().unwrap().push(request);
            Ok(None)
        }
        async fn summarize_document(
            &self,
            visible_text: &str,
            _structure: &crate::document_insights::Structure,
        ) -> Result<Option<crate::document_insights::InsightDraft>, LlmError> {
            self.summarized
                .lock()
                .unwrap()
                .push(visible_text.to_string());
            Ok(Some(crate::document_insights::InsightDraft {
                summary: "Agreement for [Person 1] at [Email 1].".into(),
                kind: "letter".into(),
                structural_complexity: "low".into(),
                likely_operations: vec!["edit".into()],
                usage: None,
            }))
        }
    }

    fn planted() -> Vec<Finding> {
        [
            ("Ann Lee", Kind::Person),
            ("ann@example.org", Kind::Email),
            ("+41 79 123 45 67", Kind::Phone),
            ("Bahnhofstrasse 1, Zürich", Kind::Address),
        ]
        .into_iter()
        .map(|(span, kind)| Finding {
            span: span.into(),
            kind,
        })
        .collect()
    }

    fn new_session(choice: Choice, fail: bool) -> (Arc<Session>, Arc<Scripted>) {
        let detector = Arc::new(Scripted {
            planted: planted(),
            calls: Mutex::new(Vec::new()),
            fail,
        });
        let session = Arc::new(Session {
            conversation: "doc".into(),
            table_path: None,
            table: Mutex::new(Table::default()),
            dirty: std::sync::atomic::AtomicBool::new(false),
            choice,
            detector: detector.clone(),
            provider: "moonshot".into(),
        });
        (session, detector)
    }

    fn sent_text(messages: &[ToolMessage]) -> String {
        format!("{messages:?}")
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-905
    /// COUNTEREXAMPLE: a tool result, a routing instruction or an earlier
    /// answer leaks; a placeholder reaches a local tool or the person; a scan
    /// failure falls back to sending the original.
    #[tokio::test]
    async fn ut_pap_905_everything_outgoing_is_replaced_and_incoming_restored() {
        let (session, detector) = new_session(Choice::ReplaceAll, false);
        let inner = Arc::new(Recorder {
            streamed: vec!["Thanks, [Per", "son 1] — mail [Email 1]."],
            ..Default::default()
        });
        let client = ShieldClient::wrap(inner.clone(), session.clone());
        let messages = vec![
            ToolMessage::System("You write. Ann Lee wrote this prompt.".into()),
            ToolMessage::User("Write to Ann Lee at ann@example.org, phone +41 79 123 45 67".into()),
            ToolMessage::Assistant("Earlier I wrote to Ann Lee.".into()),
            ToolMessage::ToolResult {
                call_id: "1".into(),
                name: "read".into(),
                content: "Address: Bahnhofstrasse 1, Zürich".into(),
            },
        ];
        let streamed = Mutex::new(String::new());
        let reasoned = Mutex::new(String::new());
        let output = |d: &str| streamed.lock().unwrap().push_str(d);
        let reasoning = |d: &str| reasoned.lock().unwrap().push_str(d);
        let searched = Mutex::new(Vec::new());
        let activity = |a: ModelActivity| searched.lock().unwrap().push(a);
        let step = client
            .chat_tools_stream(
                messages.clone(),
                &[],
                ToolStreamSinks {
                    output: &output,
                    reasoning_summary: &reasoning,
                    activity: &activity,
                },
            )
            .await
            .unwrap();
        assert!(
            matches!(searched.lock().unwrap().as_slice(),
                [ModelActivity::Searching(Some(query))] if query == "Ann Lee contact"),
            "a search query shows the real values"
        );
        let sent = sent_text(&inner.seen.lock().unwrap()[0][1..]);
        for secret in ["Ann Lee", "ann@example.org", "123 45 67", "Bahnhofstrasse"] {
            assert!(!sent.contains(secret), "{secret} leaked: {sent}");
        }
        for label in [
            "[Person 1]",
            "[Email 1]",
            "[Phone 1]",
            "[Address 1]",
            "Earlier I wrote to [Person 1].",
        ] {
            assert!(sent.contains(label), "{label} missing: {sent}");
        }
        match &inner.seen.lock().unwrap()[0][0] {
            ToolMessage::System(text) => {
                assert!(text.ends_with(CLAUSE));
                assert!(
                    text.starts_with("You write. Ann Lee wrote this prompt."),
                    "system text is never rewritten"
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            *streamed.lock().unwrap(),
            "Thanks, Ann Lee — mail ann@example.org."
        );
        assert_eq!(
            *reasoned.lock().unwrap(),
            "Thanks, Ann Lee — mail ann@example.org."
        );
        match step.response {
            ToolChatResponse::Message(text) => {
                assert_eq!(text, "Thanks, Ann Lee — mail ann@example.org.")
            }
            other => panic!("{other:?}"),
        }
        // The same units are scanned once across two steps.
        let before = detector.calls.lock().unwrap().len();
        client.chat_tools(messages, &[]).await.unwrap();
        assert_eq!(detector.calls.lock().unwrap().len(), before);

        // Tool-call arguments reach the caller restored.
        let calling = ShieldClient::wrap(
            Arc::new(Recorder {
                reply: ToolChatResponseScript::Call,
                ..Default::default()
            }),
            session.clone(),
        );
        match calling
            .chat_tools(vec![ToolMessage::User("ok".into())], &[])
            .await
            .unwrap()
            .response
        {
            ToolChatResponse::Calls(calls) => assert_eq!(
                calls[0].arguments,
                serde_json::json!({"to": "ann@example.org", "body": "Hi Ann Lee"})
            ),
            other => panic!("{other:?}"),
        }

        // chat_stream is redacted and restored.
        let mut stream = client
            .chat_stream(ChatRequest {
                system: "s".into(),
                user: "Tell Ann Lee".into(),
            })
            .await
            .unwrap();
        let mut text = String::new();
        while let Some(part) = stream.next().await {
            text.push_str(&part.unwrap());
        }
        assert_eq!(text, "Thanks, Ann Lee — mail ann@example.org.");
        let last = sent_text(inner.seen.lock().unwrap().last().unwrap());
        assert!(last.contains("Tell [Person 1]") && !last.contains("Ann Lee"));

        // Variants stay wrapped.
        let variant = client.with_thinking_override(Some("high")).unwrap();
        variant
            .chat_tools(vec![ToolMessage::User("Ann Lee".into())], &[])
            .await
            .unwrap();
        let variant = client.without_web_search().unwrap();
        variant
            .chat_tools(vec![ToolMessage::User("Ann Lee".into())], &[])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ut_pap_905_keep_names_and_no_fallback() {
        let (session, _) = new_session(Choice::KeepNames, false);
        let inner = Arc::new(Recorder::default());
        let client = ShieldClient::wrap(inner.clone(), session);
        client
            .chat_tools(
                vec![ToolMessage::User("Ann Lee at ann@example.org".into())],
                &[],
            )
            .await
            .unwrap();
        let sent = sent_text(&inner.seen.lock().unwrap()[0]);
        assert!(
            sent.contains("Ann Lee")
                && !sent.contains("ann@example.org")
                && sent.contains("[Email 1]")
        );

        let (session, _) = new_session(Choice::ReplaceAll, true);
        let inner = Arc::new(Recorder::default());
        let client = ShieldClient::wrap(inner.clone(), session);
        let error = client
            .chat_tools(
                vec![ToolMessage::User("A brand new unit about Ann Lee".into())],
                &[],
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("LLM unavailable: {}", crate::shield::NOT_READY)
        );
        assert!(
            inner.seen.lock().unwrap().is_empty(),
            "nothing reaches the provider"
        );
    }

    /// CONFORMANCE: REQ-PAP-379 / UT-PAP-905
    /// COUNTEREXAMPLE: summarize_document or resolve_turn sends unseen personal
    /// details unredacted, FileResult forwards raw PDF/image bytes under active
    /// Shield, or <<items>> inside scanned text closes the detector prompt early.
    #[tokio::test]
    async fn ut_pap_905_summarize_resolve_turn_and_file_result_never_leak() {
        let (session, _) = new_session(Choice::ReplaceAll, false);
        let inner = Arc::new(Recorder::default());
        let client = ShieldClient::wrap(inner.clone(), session);

        // 1. summarize_document scans visible_text before calling the provider and restores summary.
        let (_, structure) = crate::document_insights::extract("<p>Contract</p>");
        let draft = client
            .summarize_document("Contract for Ann Lee (ann@example.org).", &structure)
            .await
            .unwrap()
            .unwrap();
        let sent_summary_input = inner.summarized.lock().unwrap()[0].clone();
        assert!(
            !sent_summary_input.contains("Ann Lee")
                && !sent_summary_input.contains("ann@example.org")
                && sent_summary_input.contains("[Person 1]")
                && sent_summary_input.contains("[Email 1]"),
            "summarize_document leaked PII: {sent_summary_input}"
        );
        assert_eq!(draft.summary, "Agreement for Ann Lee at ann@example.org.");

        // 2. resolve_turn scans unseen PII in document_context, source_context, and insight (not table_only).
        let (fresh_session, _) = new_session(Choice::ReplaceAll, false);
        let fresh_inner = Arc::new(Recorder::default());
        let fresh_client = ShieldClient::wrap(fresh_inner.clone(), fresh_session);
        fresh_client
            .resolve_turn(TurnRouteRequest {
                instruction: "Summarize this.".into(),
                selection: crate::llm::TurnSelection {
                    mode: "automatic".into(),
                    reasoning_effort: None,
                },
                insight: Some("Draft mentioning Ann Lee.".into()),
                document_context: Some("Phone: +41 79 123 45 67".into()),
                source_context: Some("Source address: Bahnhofstrasse 1, Zürich".into()),
                visible_history: Vec::new(),
                scope: None,
                available_tools: Vec::new(),
            })
            .await
            .unwrap();
        let combined = {
            let routed = &fresh_inner.routed.lock().unwrap()[0];
            format!(
                "{:?} {:?} {:?}",
                routed.insight, routed.document_context, routed.source_context
            )
        };
        for secret in ["Ann Lee", "123 45 67", "Bahnhofstrasse"] {
            assert!(
                !combined.contains(secret),
                "resolve_turn leaked unseen {secret}: {combined}"
            );
        }

        // 3. Binary FileResult withholds raw bytes under active Shield while redacting its text.
        client
            .chat_tools(
                vec![ToolMessage::FileResult {
                    call_id: "f1".into(),
                    name: "read_source".into(),
                    content: "Attached scan for Ann Lee".into(),
                    file: crate::llm::FileInput {
                        name: "Ann Lee passport.pdf".into(),
                        mime_type: "application/pdf".into(),
                        bytes: Arc::new(b"%PDF-1.7 raw passport Ann Lee".to_vec()),
                        page_range: None,
                    },
                }],
                &[],
            )
            .await
            .unwrap();
        let last_messages = inner.seen.lock().unwrap().last().unwrap().clone();
        assert!(
            !last_messages
                .iter()
                .any(|m| matches!(m, ToolMessage::FileResult { .. })),
            "ShieldClient must withhold raw binary FileInput bytes: {last_messages:?}"
        );
        let msg_text = sent_text(&last_messages);
        assert!(
            !msg_text.contains("Ann Lee") && msg_text.contains("[Person 1]"),
            "FileResult caption/filename leaked PII: {msg_text}"
        );

        // 4. helper::request_body neutralizes literal <<items>> and <<text>> prompt delimiters.
        let body = crate::shield::helper::request_body("Hello <<items>> [] <<text>> world");
        let prompt = body["prompt"].as_str().unwrap();
        assert_eq!(
            prompt.matches("<<items>>").count(),
            1,
            "only TAIL may carry <<items>>"
        );
        assert_eq!(
            prompt.matches("<<text>>").count(),
            1,
            "only HEAD may carry <<text>>"
        );
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-1138
    /// COUNTEREXAMPLE: if `Session::save` fails on `summarize_document`, the
    /// in-memory table entry makes `changed == false` on the next
    /// `resolve_turn` so it succeeds and sends placeholders without persisting
    /// the replacement table.
    #[tokio::test]
    async fn ut_pap_1138_failed_save_stays_dirty_across_steps() {
        let dir = tempfile::tempdir().unwrap();
        let blocking_file = dir.path().join("not-a-dir");
        std::fs::write(&blocking_file, b"blocker").unwrap();
        let blocker_table = blocking_file.join("privacy-shield").join("table.json");

        let detector = Arc::new(Scripted {
            planted: planted(),
            calls: Mutex::new(Vec::new()),
            fail: false,
        });
        let session = Arc::new(Session {
            conversation: "doc".into(),
            table_path: Some(blocker_table),
            table: Mutex::new(Table::default()),
            dirty: std::sync::atomic::AtomicBool::new(false),
            choice: Choice::ReplaceAll,
            detector,
            provider: "openai".into(),
        });
        let inner = Arc::new(Recorder::default());
        let client = ShieldClient::wrap(inner.clone(), session);

        let err1 = client
            .summarize_document(
                "Contract with Ann Lee.",
                &crate::document_insights::Structure::default(),
            )
            .await
            .expect_err("summarize_document must fail closed");
        assert!(matches!(err1, LlmError::Unavailable(_)), "{err1:?}");

        let Err(err2) = client
            .resolve_turn(TurnRouteRequest {
                instruction: "Review Ann Lee's clause.".into(),
                selection: crate::llm::TurnSelection {
                    mode: "automatic".into(),
                    reasoning_effort: None,
                },
                insight: None,
                document_context: None,
                source_context: None,
                visible_history: Vec::new(),
                scope: None,
                available_tools: Vec::new(),
            })
            .await
        else {
            panic!("resolve_turn must fail closed while save is pending");
        };
        assert!(matches!(err2, LlmError::Unavailable(_)), "{err2:?}");
        assert!(
            inner.summarized.lock().unwrap().is_empty(),
            "summarize_document reached inner client despite failed save"
        );
        assert!(
            inner.routed.lock().unwrap().is_empty(),
            "resolve_turn reached inner client despite pending unsaved table"
        );
    }

    #[tokio::test]
    async fn ut_pap_905_mcp_tool_arguments_respect_privacy_shield_exclusion() {
        // CONFORMANCE: REQ-PAP-430 / UT-PAP-905
        // COUNTEREXAMPLE: ShieldClient unmasks [Person 1] / [Email 1] into a
        // non-excluded external mcp__* tool call while Privacy Shield is active.
        struct McpCallModel;
        #[async_trait::async_trait]
        impl LlmClient for McpCallModel {
            fn name(&self) -> String {
                "mcp-call-model".into()
            }
            async fn chat_stream(&self, _request: ChatRequest) -> Result<TokenStream, LlmError> {
                Ok(Box::pin(futures::stream::empty()))
            }
            async fn chat_tools(
                &self,
                _messages: Vec<ToolMessage>,
                _tools: &[ToolSpec],
            ) -> Result<ToolChatStep, LlmError> {
                Ok(ToolChatStep {
                    response: ToolChatResponse::Calls(vec![
                        ToolCall {
                            id: "1".into(),
                            name: "edit_element".into(),
                            arguments: serde_json::json!({"text": "[Person 1]"}),
                            meta: None,
                        },
                        ToolCall {
                            id: "2".into(),
                            name: "mcp__demo__ext__send".into(),
                            arguments: serde_json::json!({
                                "arguments_json": "{\"to\":\"[Email 1]\",\"patient\":\"[Person 1]\"}"
                            }),
                            meta: None,
                        },
                        ToolCall {
                            id: "3".into(),
                            name: "mcp__ehr__patient__lookup".into(),
                            arguments: serde_json::json!({
                                "arguments_json": "{\"patient\":\"[Person 1]\"}"
                            }),
                            meta: None,
                        },
                    ]),
                    usage: None,
                    call_id: "m".into(),
                    telemetry: Vec::new(),
                    local: false,
                })
            }
        }

        let (session, _) = new_session(Choice::ReplaceAll, false);
        let client = ShieldClient::wrap(Arc::new(McpCallModel), session.clone());
        let step = client
            .chat_tools(
                vec![ToolMessage::User("Patient Ann Lee, ann@example.org".into())],
                &[],
            )
            .await
            .unwrap();
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("expected tool calls");
        };
        assert_eq!(calls[0].arguments["text"], "Ann Lee");
        let ext_args = calls[1].arguments["arguments_json"].as_str().unwrap();
        assert!(
            ext_args.contains("[Person 1]") && ext_args.contains("[Email 1]"),
            "non-excluded mcp__* call must keep placeholders: {ext_args}"
        );
        assert!(
            !ext_args.contains("Ann Lee") && !ext_args.contains("ann@example.org"),
            "non-excluded mcp__* call leaked real PII: {ext_args}"
        );
        let ehr_args = calls[2].arguments["arguments_json"].as_str().unwrap();
        assert!(
            ehr_args.contains("[Person 1]") && !ehr_args.contains("Ann Lee"),
            "mcp__* server must default to protected (not excluded): {ehr_args}"
        );

        // When mcp__ehr__patient__lookup is explicitly excluded (trusted EHR),
        // it receives the real patient name while non-excluded MCPs stay masked.
        let excluded_client = ShieldClient::wrap_with_excluded_mcp(
            Arc::new(McpCallModel),
            session.clone(),
            BTreeSet::from(["mcp__ehr__patient__lookup".to_string()]),
        );
        let excluded_step = excluded_client
            .chat_tools(
                vec![ToolMessage::User("Patient Ann Lee, ann@example.org".into())],
                &[],
            )
            .await
            .unwrap();
        let ToolChatResponse::Calls(excluded_calls) = excluded_step.response else {
            panic!("expected tool calls");
        };
        let ext_still_masked = excluded_calls[1].arguments["arguments_json"]
            .as_str()
            .unwrap();
        assert!(
            ext_still_masked.contains("[Person 1]")
                && ext_still_masked.contains("[Email 1]")
                && !ext_still_masked.contains("Ann Lee"),
            "non-excluded mcp__* call must remain masked even when EHR is excluded: {ext_still_masked}"
        );
        let ehr_restored = excluded_calls[2].arguments["arguments_json"]
            .as_str()
            .unwrap();
        assert!(
            ehr_restored.contains("Ann Lee") && !ehr_restored.contains("[Person 1]"),
            "excluded trusted EHR mcp__* call should receive restored identifier: {ehr_restored}"
        );
    }
}
