//! Moonshot Kimi provider (REQ-PAP-095, DET-PAP-065).
//!
//! Kimi K3 uses Moonshot's OpenAI-shaped Chat Completions API, but its
//! preserved reasoning and visual-file lifecycle are provider-specific. Keep
//! those details here instead of weakening the provider-neutral boundary.

use base64::Engine;
use futures::StreamExt;
use serde_json::json;

use super::{
    ChatRequest, FileInput, LlmClient, LlmError, TokenStream, TokenUsage, ToolCall,
    ToolChatResponse, ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};
use std::sync::Arc;

#[path = "moonshot/application.rs"]
pub(crate) mod application;
#[path = "moonshot/session.rs"]
mod session;

pub struct MoonshotClient {
    base_url: String,
    model: String,
    api_key: String,
    /// The entry's configured reasoning-effort level (DET-PAP-021 1c, issue
    /// #350). `None` keeps the adapter's established `reasoning_effort: "max"`
    /// request byte-for-byte — the option adds a dial, it changes no
    /// unconfigured entry.
    thinking_level: Option<String>,
    context_window: Option<u64>,
    http: reqwest::Client,
    session: Option<Arc<session::Session>>,
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_moonshot_generation_deadline() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: this adapter bypasses the shared generation deadline.
    let client = MoonshotClient::new(String::new(), String::new(), String::new());
    crate::llm::generation_deadline_tests::assert_two_hour_stream(client.http).await;
}

impl MoonshotClient {
    pub fn new(base_url: String, model: String, api_key: String) -> Self {
        Self {
            base_url,
            model,
            api_key,
            thinking_level: None,
            context_window: None,
            http: super::generation_http_client(),
            session: None,
        }
    }

    pub fn with_thinking_level(mut self, level: Option<String>) -> Self {
        self.thinking_level = level;
        self
    }

    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }

    fn clone_client(&self) -> Self {
        Self {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: self.api_key.clone(),
            thinking_level: self.thinking_level.clone(),
            context_window: self.context_window,
            http: self.http.clone(),
            session: self.session.clone(),
        }
    }

    pub(crate) fn clone_with_thinking(&self, level: Option<String>) -> Self {
        let mut next = self.clone_client();
        next.thinking_level = level;
        next
    }

    fn completions_url(&self) -> String {
        format!(
            "{}/v1/chat/completions",
            self.base_url.trim_end_matches('/')
        )
    }

    fn request_body(
        &self,
        messages: Vec<serde_json::Value>,
        tools: Option<&[ToolSpec]>,
        stream: bool,
    ) -> serde_json::Value {
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            // K3's documented dial (issue #350): the configured level, or the
            // established "max" — also the provider default — when none is.
            "reasoning_effort": self.thinking_level.as_deref().unwrap_or("max"),
            "stream": stream,
        });
        if let Some(tools) = tools {
            body["tools"] = serde_json::Value::Array(
                tools
                    .iter()
                    .map(|tool| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": tool.name,
                                "description": tool.description,
                                "parameters": tool.parameters,
                            }
                        })
                    })
                    .collect(),
            );
            // REQ-PAP-095 / DET-PAP-065: enter the outline-first workflow
            // for each new user turn, then permit a normal final answer. K3
            // thinking supports required, but not forcing a named function.
            let messages = body["messages"].as_array().expect("serialized messages");
            let needs_entry = tools.iter().any(|tool| tool.name == "get_outline")
                && messages
                    .iter()
                    .rposition(|message| {
                        message["role"] == "user" && message["content"].is_string()
                    })
                    .is_some_and(|last_user| {
                        !messages[last_user + 1..]
                            .iter()
                            .any(|message| message["role"] == "tool")
                    });
            body["tool_choice"] = json!(if needs_entry { "required" } else { "auto" });
        }
        body
    }

    async fn send_json(&self, body: serde_json::Value) -> Result<reqwest::Response, LlmError> {
        let response = self
            .http
            .post(self.completions_url())
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach the Moonshot API: {error}"
                )))
            })?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let message = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| value["error"]["message"].as_str().map(str::to_owned))
            .unwrap_or(text);
        Err(LlmError::transient_if(
            status,
            LlmError::Unavailable(format!("Moonshot returned {status}: {message}")),
        ))
    }

    async fn upload_video(&self, file: &FileInput) -> Result<String, LlmError> {
        let part = crate::llm::multipart_file(file)
            .mime_str(&file.mime_type)
            .map_err(|error| {
                LlmError::Protocol(format!("invalid Moonshot video MIME type: {error}"))
            })?;
        let form = reqwest::multipart::Form::new()
            .text("purpose", "video")
            .part("file", part);
        let response = self
            .http
            .post(format!("{}/v1/files", self.base_url.trim_end_matches('/')))
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|error| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot upload video to Moonshot: {error}"
                )))
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            LlmError::Protocol(format!("cannot read Moonshot file response: {error}"))
        })?;
        if !status.is_success() {
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!("Moonshot file upload returned {status}: {text}")),
            ));
        }
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| value["id"].as_str().map(str::to_owned))
            .ok_or_else(|| LlmError::Protocol("Moonshot file upload returned no file id".into()))
    }

    async fn delete_file(&self, file_id: &str) -> Result<(), LlmError> {
        let response = self
            .http
            .delete(format!(
                "{}/v1/files/{file_id}",
                self.base_url.trim_end_matches('/')
            ))
            .bearer_auth(&self.api_key)
            .send()
            .await
            .map_err(|error| {
                LlmError::Unavailable(format!("cannot delete temporary Moonshot file: {error}"))
            })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(LlmError::Unavailable(format!(
                "Moonshot temporary file cleanup returned {}",
                response.status()
            )))
        }
    }

    async fn map_messages(
        &self,
        messages: Vec<ToolMessage>,
    ) -> Result<(Vec<serde_json::Value>, Vec<String>), LlmError> {
        let mut output = Vec::new();
        let mut uploaded = Vec::new();
        // Issue #830 / DET-PAP-065: an assistant tool-call batch must be
        // answered by one contiguous block of tool messages. Approved files
        // therefore wait here and follow as one user message once every result
        // of the batch has been emitted, never between two tool results.
        let mut attachments: Vec<serde_json::Value> = Vec::new();
        let flush = |output: &mut Vec<serde_json::Value>,
                     attachments: &mut Vec<serde_json::Value>| {
            if !attachments.is_empty() {
                output.push(json!({"role":"user", "content": std::mem::take(attachments)}));
            }
        };
        for message in messages {
            if !matches!(
                message,
                ToolMessage::ToolResult { .. } | ToolMessage::FileResult { .. }
            ) {
                flush(&mut output, &mut attachments);
            }
            match message {
                ToolMessage::System(content) => {
                    output.push(json!({"role":"system", "content":content}));
                }
                ToolMessage::User(content) => {
                    output.push(json!({"role":"user", "content":content}));
                }
                ToolMessage::Assistant(content) => {
                    output.push(json!({"role":"assistant", "content":content}));
                }
                ToolMessage::AssistantToolCalls(calls) => {
                    if let Some(meta) = calls.first().and_then(|call| call.meta.clone()) {
                        output.push(meta);
                    } else {
                        output.push(json!({
                            "role": "assistant",
                            "content": null,
                            "tool_calls": calls.iter().map(|call| json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments.to_string(),
                                }
                            })).collect::<Vec<_>>()
                        }));
                    }
                }
                ToolMessage::ToolResult {
                    call_id, content, ..
                } => output.push(json!({
                    "role":"tool", "tool_call_id":call_id, "content":content
                })),
                ToolMessage::FileResult {
                    call_id,
                    content,
                    file,
                    ..
                } => {
                    output.push(json!({
                        "role":"tool", "tool_call_id":call_id, "content":content
                    }));
                    let part = if file.mime_type.starts_with("image/") {
                        let data =
                            base64::engine::general_purpose::STANDARD.encode(file.bytes.as_ref());
                        json!({
                            "type":"image_url",
                            "image_url":{"url":format!("data:{};base64,{data}", file.mime_type)}
                        })
                    } else if file.mime_type.starts_with("video/") {
                        let id = match self.upload_video(&file).await {
                            Ok(id) => id,
                            Err(error) => {
                                self.cleanup(&uploaded).await;
                                return Err(error);
                            }
                        };
                        uploaded.push(id.clone());
                        json!({"type":"video_url", "video_url":{"url":format!("ms://{id}")}})
                    } else {
                        self.cleanup(&uploaded).await;
                        return Err(LlmError::Inference(format!(
                            "Moonshot cannot attach '{}' ({})",
                            file.name, file.mime_type
                        )));
                    };
                    attachments.push(json!({"type":"text", "text":format!("Papyrus approved and attached '{}'.", file.name)}));
                    attachments.push(part);
                }
            }
        }
        flush(&mut output, &mut attachments);
        Ok((output, uploaded))
    }

    /// Issue #924: hand the answer Kimi sent to the bound conversation.
    fn record_answer(&self, value: &serde_json::Value) {
        if let (Some(session), Some(message)) = (
            &self.session,
            value["choices"]
                .get(0)
                .and_then(|choice| choice.get("message")),
        ) {
            session.record_answer(message);
        }
    }

    async fn cleanup(&self, uploaded: &[String]) {
        for file_id in uploaded {
            let _ = self.delete_file(file_id).await;
        }
    }
}

fn parse_tool_response(value: &serde_json::Value) -> Result<ToolChatResponse, LlmError> {
    let message = value["choices"]
        .get(0)
        .and_then(|choice| choice.get("message"))
        .ok_or_else(|| LlmError::Protocol("Moonshot response has no assistant message".into()))?;
    if let Some(raw_calls) = message.get("tool_calls").and_then(|value| value.as_array()) {
        if !raw_calls.is_empty() {
            let meta = json!({
                "role": "assistant",
                "content": message.get("content").cloned().unwrap_or(serde_json::Value::Null),
                "reasoning_content": message.get("reasoning_content").cloned().unwrap_or(serde_json::Value::Null),
                "tool_calls": raw_calls,
            });
            let mut calls = Vec::new();
            for raw in raw_calls {
                let id = raw["id"]
                    .as_str()
                    .ok_or_else(|| LlmError::Protocol("Moonshot tool call has no id".into()))?;
                let name = raw["function"]["name"]
                    .as_str()
                    .ok_or_else(|| LlmError::Protocol("Moonshot tool call has no name".into()))?;
                let arguments = raw["function"]["arguments"].as_str().unwrap_or("{}");
                calls.push(ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    arguments: serde_json::from_str(arguments).map_err(|error| {
                        LlmError::Protocol(format!("invalid Moonshot function arguments: {error}"))
                    })?,
                    meta: Some(meta.clone()),
                });
            }
            return Ok(ToolChatResponse::Calls(calls));
        }
    }
    if let Some(reason) = value["choices"][0]["finish_reason"]
        .as_str()
        .filter(|reason| matches!(*reason, "tool_calls" | "function_call"))
    {
        let mut fields = Vec::new();
        if message["reasoning_content"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
        {
            fields.push("reasoning");
        }
        if message["content"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
        {
            fields.push("content");
        }
        let received = if fields.is_empty() {
            "none".to_string()
        } else {
            fields.join(", ")
        };
        return Err(LlmError::Protocol(format!(
            "Moonshot stopped for {reason} without any tool calls (received: {received})"
        )));
    }
    Ok(ToolChatResponse::Message(
        message["content"].as_str().unwrap_or_default().to_owned(),
    ))
}

/// Moonshot's OpenAI-shaped completion states usage beside `choices`
/// (DET-PAP-094; cache reads verified 2026-07-30). K3's automatic prefix
/// caching states its hits as a flat `cached_tokens` beside the other counts,
/// with the OpenAI-shaped `prompt_tokens_details.cached_tokens` as the nested
/// home; the flat field is read first (DET-PAP-094 3a).
pub(crate) fn parse_usage(value: &serde_json::Value) -> Option<TokenUsage> {
    let usage = &value["usage"];
    TokenUsage::from_fields(
        usage,
        "prompt_tokens",
        "completion_tokens",
        Some("total_tokens"),
        super::token_count(usage, "cached_tokens")
            .or_else(|| super::token_count(&usage["prompt_tokens_details"], "cached_tokens")),
    )
}

/// One SSE line's JSON payload, or `None` for non-data lines and `[DONE]`.
fn sse_value(line: &str) -> Result<Option<serde_json::Value>, LlmError> {
    let Some(data) = line.strip_prefix("data:") else {
        return Ok(None);
    };
    let data = data.trim();
    if data.is_empty() || data == "[DONE]" {
        return Ok(None);
    }
    serde_json::from_str(data)
        .map(Some)
        .map_err(|error| LlmError::Protocol(format!("invalid Moonshot SSE JSON: {error}")))
}

fn sse_content(line: &str) -> Result<Option<String>, LlmError> {
    Ok(sse_value(line)?.and_then(|value| {
        value["choices"]
            .get(0)
            .and_then(|choice| choice["delta"]["content"].as_str())
            .filter(|content| !content.is_empty())
            .map(str::to_owned)
    }))
}

/// Assemble the one complete assistant message a non-streaming completion
/// would carry, from OpenAI-shaped chunks (DET-PAP-065, DD-127; chunk grammar
/// verified live 2026-07-30 against `kimi-k3`): `delta.content` concatenates
/// (and is the only text handed on for display), `delta.reasoning_content`
/// concatenates but never displays, `delta.tool_calls` fragments merge by
/// `index`, and usage is taken from whichever chunks state it.
#[derive(Default)]
pub(crate) struct ChunkAssembler {
    content: String,
    reasoning: String,
    calls: Vec<(String, String, String)>, // (id, name, argument fragments)
    usage: Option<serde_json::Value>,
    finish_reason: Option<String>,
}

impl ChunkAssembler {
    /// Digest one chunk. Returns the displayable content delta, if any.
    pub(crate) fn apply(&mut self, value: &serde_json::Value) -> Option<String> {
        if let Some(usage) = value.get("usage").filter(|usage| usage.is_object()) {
            self.usage = Some(usage.clone());
        }
        if let Some(reason) = value["choices"][0]["finish_reason"]
            .as_str()
            .filter(|reason| !reason.is_empty() && *reason != "null")
        {
            self.finish_reason = Some(reason.to_string());
        }
        let delta = &value["choices"][0]["delta"];
        if let Some(reasoning) = delta["reasoning_content"].as_str() {
            self.reasoning.push_str(reasoning);
        }
        if let Some(fragments) = delta["tool_calls"].as_array() {
            for fragment in fragments {
                let index = fragment["index"]
                    .as_u64()
                    .map(|index| index as usize)
                    .unwrap_or(self.calls.len().saturating_sub(1));
                while self.calls.len() <= index {
                    self.calls
                        .push((String::new(), String::new(), String::new()));
                }
                let slot = &mut self.calls[index];
                if let Some(id) = fragment["id"].as_str() {
                    slot.0 = id.to_string();
                }
                if let Some(name) = fragment["function"]["name"].as_str() {
                    slot.1 = name.to_string();
                }
                if let Some(arguments) = fragment["function"]["arguments"].as_str() {
                    slot.2.push_str(arguments);
                }
            }
        }
        let content = delta["content"].as_str().filter(|text| !text.is_empty())?;
        self.content.push_str(content);
        Some(content.to_string())
    }

    /// The assembled completion in the exact non-streaming response shape, so
    /// `parse_tool_response`/`parse_usage` — and therefore `ToolCall.meta`
    /// replay — treat streamed and whole responses identically.
    pub(crate) fn finish(self) -> serde_json::Value {
        let mut message = json!({
            "role": "assistant",
            "content": if self.content.is_empty() {
                serde_json::Value::Null
            } else {
                json!(self.content)
            },
        });
        if !self.reasoning.is_empty() {
            message["reasoning_content"] = json!(self.reasoning);
        }
        if !self.calls.is_empty() {
            message["tool_calls"] = json!(self
                .calls
                .into_iter()
                .map(|(id, name, arguments)| json!({
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments },
                }))
                .collect::<Vec<_>>());
        }
        let mut choice = json!({ "message": message });
        if let Some(reason) = self.finish_reason {
            choice["finish_reason"] = json!(reason);
        }
        let mut value = json!({ "choices": [choice] });
        if let Some(usage) = self.usage {
            value["usage"] = usage;
        }
        value
    }
}

#[async_trait::async_trait]
impl LlmClient for MoonshotClient {
    async fn acquire_conversation_lease(
        &self,
        scope: super::ConversationScope<'_>,
    ) -> Option<Box<dyn super::ConversationLease>> {
        Some(session::turn_lease(scope).await)
    }

    async fn bind_conversation(
        &self,
        scope: super::ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Option<super::BoundConversation>, LlmError> {
        let mut client = self.clone_client();
        client.session = Some(Arc::new(session::Session::bind(self, scope, history)?));
        Ok(Some(super::BoundConversation {
            client: Arc::new(client),
            context: super::ConversationContext {
                history: super::HistoryAvailability::Included,
                requires_document_revision: true,
            },
        }))
    }

    fn finish_context_history(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        self.session
            .as_ref()
            .map_or(Ok(()), |session| session.finish(history))
    }

    fn unbound_helper_client(&self) -> Option<Arc<dyn LlmClient>> {
        let mut client = self.clone_client();
        client.session = None;
        Some(Arc::new(client))
    }

    fn name(&self) -> String {
        format!("moonshot/{}", self.model)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn context_window(&self) -> Option<u64> {
        self.context_window
    }

    fn with_thinking_override(&self, level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
        Some(Arc::new(
            self.clone_with_thinking(level.map(str::to_string)),
        ))
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let messages = vec![
            json!({"role":"system", "content":request.system}),
            json!({"role":"user", "content":request.user}),
        ];
        let response = self
            .send_json(self.request_body(messages, None, true))
            .await?;
        let mut bytes = response.bytes_stream();
        Ok(Box::pin(async_stream::stream! {
            let mut buffer = Vec::new();
            while let Some(chunk) = bytes.next().await {
                match chunk {
                    Ok(chunk) => buffer.extend_from_slice(&chunk),
                    Err(error) => {
                        yield Err(LlmError::transient(LlmError::Protocol(format!("cannot read Moonshot stream: {error}"))));
                        return;
                    }
                }
                while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    let line = match std::str::from_utf8(&line) {
                        Ok(line) => line.trim_end_matches(['\r', '\n']),
                        Err(error) => {
                            yield Err(LlmError::Protocol(format!("invalid UTF-8 in Moonshot stream: {error}")));
                            return;
                        }
                    };
                    match sse_content(line) {
                        Ok(Some(content)) => yield Ok(content),
                        Ok(None) => {}
                        Err(error) => {
                            yield Err(error);
                            return;
                        }
                    }
                }
            }
            if !buffer.is_empty() {
                let line = match std::str::from_utf8(&buffer) {
                    Ok(line) => line.trim(),
                    Err(error) => {
                        yield Err(LlmError::Protocol(format!("invalid UTF-8 in Moonshot stream: {error}")));
                        return;
                    }
                };
                match sse_content(line) {
                    Ok(Some(content)) => yield Ok(content),
                    Ok(None) => {}
                    Err(error) => yield Err(error),
                }
            }
        }))
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let (mut messages, uploaded) = self.map_messages(messages).await?;
        if let Some(session) = &self.session {
            session.prepend(&mut messages)?;
        }
        let result = async {
            let response = self
                .send_json(self.request_body(messages, Some(tools), false))
                .await?;
            let value = response
                .json::<serde_json::Value>()
                .await
                .map_err(|error| {
                    LlmError::Protocol(format!("invalid Moonshot response JSON: {error}"))
                })?;
            self.record_answer(&value);
            parse_tool_response(&value)
                .map(|response| ToolChatStep::new(response, parse_usage(&value)))
        }
        .await;
        self.cleanup(&uploaded).await;
        result
    }

    /// DET-PAP-065 (DD-127): the tool body with `stream: true` and
    /// `stream_options.include_usage`, assembled back into the one complete
    /// assistant message the established parser and replay metadata expect.
    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let (mut messages, uploaded) = self.map_messages(messages).await?;
        if let Some(session) = &self.session {
            session.prepend(&mut messages)?;
        }
        let result = async {
            let mut body = self.request_body(messages, Some(tools), true);
            // Only the tool stream asks for the trailing usage chunk; the
            // plain-chat stream stays byte-identical to what it always sent.
            body["stream_options"] = json!({ "include_usage": true });
            let response = self.send_json(body).await?;
            let mut assembler = ChunkAssembler::default();
            let mut bytes = response.bytes_stream();
            let mut buffer = Vec::new();
            let digest = |line: &str, assembler: &mut ChunkAssembler| -> Result<(), LlmError> {
                if let Some(value) = sse_value(line)? {
                    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
                        let message = error["message"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| error.to_string());
                        let code = error["code"]
                            .as_str()
                            .or_else(|| error["type"].as_str())
                            .unwrap_or_default();
                        let err = LlmError::Unavailable(format!("Moonshot error: {message}"));
                        return Err(if crate::llm::transient_error_kind(code) {
                            LlmError::transient(err)
                        } else {
                            err
                        });
                    }
                    if let Some(text) = assembler.apply(&value) {
                        (streams.output)(&text);
                    }
                }
                Ok(())
            };
            while let Some(chunk) = bytes.next().await {
                let chunk = chunk.map_err(|error| {
                    LlmError::transient(LlmError::Protocol(format!(
                        "cannot read Moonshot stream: {error}"
                    )))
                })?;
                buffer.extend_from_slice(&chunk);
                while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    let line = std::str::from_utf8(&line)
                        .map_err(|error| {
                            LlmError::Protocol(format!("invalid UTF-8 in Moonshot stream: {error}"))
                        })?
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    digest(&line, &mut assembler)?;
                }
            }
            if !buffer.is_empty() {
                let line = std::str::from_utf8(&buffer)
                    .map_err(|error| {
                        LlmError::Protocol(format!("invalid UTF-8 in Moonshot stream: {error}"))
                    })?
                    .trim()
                    .to_string();
                digest(&line, &mut assembler)?;
            }
            let value = assembler.finish();
            self.record_answer(&value);
            parse_tool_response(&value)
                .map(|response| ToolChatStep::new(response, parse_usage(&value)))
        }
        .await;
        self.cleanup(&uploaded).await;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_968_moonshot_marks_temporary_failures() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
        // COUNTEREXAMPLE: a busy Moonshot answer is not marked temporary, or
        // a refused request (400, 401) is.
        for (status, temporary) in crate::llm::UT_PAP_968_STATUSES {
            let base = crate::llm::status_endpoint(status).await;
            let client = MoonshotClient::new(base, "kimi-test".into(), "key".into());
            let error = client
                .chat_tools(vec![ToolMessage::User("hello".into())], &[])
                .await
                .expect_err("scripted failure");
            assert_eq!(error.is_transient(), temporary, "{status}: {error}");
        }
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn ut_pap_074_native_authoring_entry_per_user_turn() {
        // CONFORMANCE: REQ-PAP-095 / UT-PAP-074
        // COUNTEREXAMPLE: auto permits Kimi to claim a continuation edit without
        // any tool, while required after a result prevents a normal final answer.
        let client = MoonshotClient::new(
            "https://unused.invalid".into(),
            "kimi-k3".into(),
            "unused".into(),
        );
        let outline = ToolSpec {
            name: "get_outline".into(),
            description: "Read outline".into(),
            parameters: json!({"type":"object","properties":{}}),
        };
        let user = json!({"role":"user","content":"Append a paragraph"});
        let call = json!({"role":"assistant","content":null,"reasoning_content":"opaque","tool_calls":[{"id":"c1","type":"function","function":{"name":"get_outline","arguments":"{}"}}]});
        let result = json!({"role":"tool","tool_call_id":"c1","content":"outline"});
        let cases = [
            (vec![user.clone()], "required"),
            (vec![result.clone(), user.clone()], "required"),
            (vec![user.clone(), call.clone()], "required"),
            (vec![user.clone(), call.clone(), result.clone()], "auto"),
            (
                vec![
                    user.clone(),
                    call.clone(),
                    result.clone(),
                    json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,test"}}]}),
                ],
                "auto",
            ),
            (vec![user.clone(), call, result, user.clone()], "required"),
            (vec![json!({"role":"system","content":"hello"})], "auto"),
        ];
        for stream in [false, true] {
            for (messages, expected) in &cases {
                let body = client.request_body(
                    messages.clone(),
                    Some(std::slice::from_ref(&outline)),
                    stream,
                );
                assert_eq!(body["tool_choice"], *expected, "{messages:?}");
                assert_eq!(body["messages"], json!(messages));
                assert_eq!(body["stream"], stream);
                assert_eq!(body["reasoning_effort"], "max");
                assert_eq!(
                    body["tools"],
                    json!([{"type":"function","function":{"name":outline.name,"description":outline.description,"parameters":outline.parameters}}])
                );
            }
            let other = ToolSpec {
                name: "get_outline_extra".into(),
                ..outline.clone()
            };
            for tools in [vec![], vec![other]] {
                assert_eq!(
                    client.request_body(vec![user.clone()], Some(&tools), stream)["tool_choice"],
                    "auto"
                );
            }
            assert!(client
                .request_body(vec![user.clone()], None, stream)
                .get("tool_choice")
                .is_none());
        }
    }

    /// UT-PAP-074: K3 reasoning is preserved for replay but excluded from
    /// streamed document content; all provider-fixed sampling fields stay absent.
    #[test]
    fn ut_pap_074_k3_body_stream_and_tool_replay() {
        let client = MoonshotClient::new(
            "https://configured.invalid".into(),
            "model".into(),
            "secret".into(),
        );
        let body = client.request_body(
            vec![json!({"role":"user", "content":"hello"})],
            Some(&[ToolSpec {
                name: "read".into(),
                description: "Read".into(),
                parameters: json!({"type":"object"}),
            }]),
            false,
        );
        assert_eq!(
            body["reasoning_effort"], "max",
            "no configured level keeps the established max request byte-for-byte"
        );
        assert_eq!(body["tool_choice"], "auto");
        for fixed in [
            "temperature",
            "top_p",
            "n",
            "presence_penalty",
            "frequency_penalty",
        ] {
            assert!(body.get(fixed).is_none());
        }
        // Issue #350: the configured dial reaches the wire exactly as declared.
        let dialed = MoonshotClient::new(
            "https://configured.invalid".into(),
            "model".into(),
            "secret".into(),
        )
        .with_thinking_level(Some("low".into()));
        let dialed_body =
            dialed.request_body(vec![json!({"role":"user", "content":"hello"})], None, true);
        assert_eq!(dialed_body["reasoning_effort"], "low");
        let overridden = MoonshotClient::new(
            "https://configured.invalid".into(),
            "model".into(),
            "secret".into(),
        )
        .clone_with_thinking(Some("high".into()));
        assert_eq!(
            overridden.request_body(vec![json!({"role":"user", "content":"hello"})], None, false)
                ["reasoning_effort"],
            "high"
        );
        assert_eq!(
            MoonshotClient::new(
                "https://configured.invalid".into(),
                "model".into(),
                "secret".into(),
            )
            .request_body(vec![json!({"role":"user", "content":"hello"})], None, false)
                ["reasoning_effort"],
            "max"
        );
        assert_eq!(sse_content(r#"data: {"choices":[{"delta":{"reasoning_content":"private","content":"answer"}}]}"#).unwrap().as_deref(), Some("answer"));
        assert_eq!(sse_content("data: [DONE]").unwrap(), None);

        let response = json!({"choices":[{"message":{
            "role":"assistant", "content":null, "reasoning_content":"private",
            "tool_calls":[
                {"id":"c1","type":"function","function":{"name":"read","arguments":"{\"id\":1}"}},
                {"id":"c2","type":"function","function":{"name":"read","arguments":"{\"id\":2}"}}
            ]
        }}]});
        let ToolChatResponse::Calls(calls) = parse_tool_response(&response).unwrap() else {
            panic!("calls")
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].arguments["id"], 1);
        assert_eq!(
            calls[0].meta.as_ref().unwrap()["reasoning_content"],
            "private"
        );
    }

    #[tokio::test]
    async fn ut_pap_074_replays_one_complete_assistant_turn_and_inlines_images() {
        let client = MoonshotClient::new(
            "https://configured.invalid".into(),
            "model".into(),
            "secret".into(),
        );
        let assistant = json!({
            "role":"assistant",
            "content":null,
            "reasoning_content":"preserved",
            "tool_calls":[
                {"id":"c1","type":"function","function":{"name":"read","arguments":"{}"}},
                {"id":"c2","type":"function","function":{"name":"read","arguments":"{}"}}
            ]
        });
        let calls = vec![
            ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({}),
                meta: Some(assistant.clone()),
            },
            ToolCall {
                id: "c2".into(),
                name: "read".into(),
                arguments: json!({}),
                meta: Some(assistant),
            },
        ];
        let (messages, uploaded) = client
            .map_messages(vec![
                ToolMessage::AssistantToolCalls(calls),
                ToolMessage::ToolResult {
                    call_id: "c1".into(),
                    name: "read".into(),
                    content: "ok".into(),
                },
                ToolMessage::FileResult {
                    call_id: "c2".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file: FileInput {
                        name: "figure.png".into(),
                        mime_type: "image/png".into(),
                        bytes: std::sync::Arc::new(vec![1, 2, 3]),
                        page_range: None,
                    },
                },
            ])
            .await
            .unwrap();
        assert!(uploaded.is_empty());
        assert_eq!(
            messages
                .iter()
                .filter(|message| message["role"] == "assistant")
                .count(),
            1
        );
        assert_eq!(messages[0]["reasoning_content"], "preserved");
        assert_eq!(messages[1]["tool_call_id"], "c1");
        assert_eq!(messages[2]["tool_call_id"], "c2");
        assert_eq!(messages[3]["content"][1]["type"], "image_url");
        assert_eq!(
            messages[3]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AQID"
        );
    }

    /// Issue #830: image results inside one tool-call batch never interrupt
    /// the batch's tool-response block.
    #[tokio::test]
    async fn ut_pap_763_tool_batch_answers_every_call_before_attachments() {
        // CONFORMANCE: REQ-PAP-095 / UT-PAP-763
        // COUNTEREXAMPLE: the pre-#830 mapper emits tool(A), user(image A),
        // tool(B), … — Moonshot answers 400 "tool_call_ids did not have response
        // messages" because a user message interrupts the batch.
        let client = MoonshotClient::new(
            "https://configured.invalid".into(),
            "model".into(),
            "secret".into(),
        );
        let batch = |ids: &[&str]| {
            let meta = json!({
                "role":"assistant",
                "content":null,
                "reasoning_content":format!("thinking {}", ids.join("+")),
                "tool_calls": ids.iter().map(|id| json!({"id":id,"type":"function","function":{"name":"view_image","arguments":"{}"}})).collect::<Vec<_>>()
            });
            ToolMessage::AssistantToolCalls(
                ids.iter()
                    .map(|id| ToolCall {
                        id: (*id).into(),
                        name: "view_image".into(),
                        arguments: json!({}),
                        meta: Some(meta.clone()),
                    })
                    .collect(),
            )
        };
        let image = |id: &str, name: &str, mime: &str, bytes: Vec<u8>| ToolMessage::FileResult {
            call_id: id.into(),
            name: "view_image".into(),
            content: format!("approved {id}"),
            file: FileInput {
                name: name.into(),
                mime_type: mime.into(),
                bytes: std::sync::Arc::new(bytes),
                page_range: None,
            },
        };
        let text = |id: &str, content: &str| ToolMessage::ToolResult {
            call_id: id.into(),
            name: "view_image".into(),
            content: content.into(),
        };
        let (messages, uploaded) = client
            .map_messages(vec![
                ToolMessage::User("look at the pictures".into()),
                // Batch one: image first, a refusal in the middle, images last.
                batch(&["a", "b", "c", "d"]),
                image("a", "first.png", "image/png", vec![1, 2, 3]),
                text("b", "The author declined to send this picture."),
                image("c", "third.jpeg", "image/jpeg", vec![4, 5]),
                image("d", "fourth.png", "image/png", vec![6]),
                // Batch two stays separate: a text result, then an image.
                batch(&["e", "f"]),
                text("e", "read"),
                image("f", "sixth.png", "image/png", vec![7, 8, 9]),
                ToolMessage::Assistant("done".into()),
            ])
            .await
            .unwrap();
        assert!(uploaded.is_empty());
        let roles: Vec<&str> = messages
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            [
                "user",
                "assistant",
                "tool",
                "tool",
                "tool",
                "tool",
                "user",
                "assistant",
                "tool",
                "tool",
                "user",
                "assistant"
            ],
            "each batch: every tool result, then the attachments"
        );
        assert_eq!(messages[1]["reasoning_content"], "thinking a+b+c+d");
        assert_eq!(messages[7]["reasoning_content"], "thinking e+f");
        for (index, (id, content)) in [
            (2, ("a", "approved a")),
            (3, ("b", "The author declined to send this picture.")),
            (4, ("c", "approved c")),
            (5, ("d", "approved d")),
            (8, ("e", "read")),
            (9, ("f", "approved f")),
        ] {
            assert_eq!(messages[index]["tool_call_id"], id);
            assert_eq!(messages[index]["content"], content);
        }
        assert_eq!(
            messages[6]["content"],
            json!([
                {"type":"text","text":"Papyrus approved and attached 'first.png'."},
                {"type":"image_url","image_url":{"url":"data:image/png;base64,AQID"}},
                {"type":"text","text":"Papyrus approved and attached 'third.jpeg'."},
                {"type":"image_url","image_url":{"url":"data:image/jpeg;base64,BAU="}},
                {"type":"text","text":"Papyrus approved and attached 'fourth.png'."},
                {"type":"image_url","image_url":{"url":"data:image/png;base64,Bg=="}},
            ])
        );
        assert_eq!(
            messages[10]["content"],
            json!([
                {"type":"text","text":"Papyrus approved and attached 'sixth.png'."},
                {"type":"image_url","image_url":{"url":"data:image/png;base64,BwgJ"}},
            ])
        );
        assert_eq!(messages[11], json!({"role":"assistant","content":"done"}));
    }

    /// UT-PAP-074 (DET-PAP-065, DD-127): streamed chunks assemble into the one
    /// complete assistant message — content to the sink, reasoning withheld,
    /// indexed tool-call fragments merged, usage from the stating chunks.
    #[tokio::test]
    async fn ut_pap_074_streams_tool_steps_and_assembles_the_turn() {
        async fn chat(axum::Json(body): axum::Json<serde_json::Value>) -> axum::response::Response {
            assert_eq!(body["stream"], true);
            assert_eq!(
                body["stream_options"]["include_usage"], true,
                "the tool stream asks for the trailing usage chunk"
            );
            assert_eq!(body["reasoning_effort"], "max");
            let mut sse = String::new();
            for frame in [
                json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"On "}}]}),
                json!({"choices":[{"index":0,"delta":{"reasoning_content":"private"}}]}),
                json!({"choices":[{"index":0,"delta":{"content":"it."}}]}),
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"read_0","type":"function","function":{"name":"read","arguments":""}}]}}]}),
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"id\":"}}]}}]}),
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]}}]}),
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],
                       "usage":{"prompt_tokens":159,"completion_tokens":65,"total_tokens":224,"cached_tokens":128}}),
                json!({"choices":[],
                       "usage":{"prompt_tokens":159,"completion_tokens":65,"total_tokens":224,"cached_tokens":128}}),
            ] {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(chat));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client =
            MoonshotClient::new(format!("http://{address}"), "kimi-k3".into(), "key".into());
        let seen = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |text: &str| seen.lock().unwrap().push(text.to_string());
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("streamed step");
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            ["On ", "it."],
            "content streams in order; reasoning_content never shows"
        );
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("calls")
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "read_0");
        assert_eq!(calls[0].name, "read");
        assert_eq!(
            calls[0].arguments["id"], 1,
            "argument fragments concatenate"
        );
        let meta = calls[0].meta.as_ref().expect("replay metadata");
        assert_eq!(
            meta["reasoning_content"], "private",
            "the assembled message preserves reasoning for replay"
        );
        assert_eq!(meta["content"], "On it.");
        let usage = step.usage.expect("the stating chunks carried usage");
        assert_eq!(usage.total, Some(224));
        assert_eq!(usage.cached, Some(128));
    }

    /// TEST-EVIDENCE: IT-PAP-052
    #[tokio::test]
    async fn ut_pap_074_streams_answers_and_cleans_up_temporary_video() {
        #[derive(Clone, Default)]
        struct Counts {
            uploads: std::sync::Arc<AtomicUsize>,
            chats: std::sync::Arc<AtomicUsize>,
            deletes: std::sync::Arc<AtomicUsize>,
        }
        async fn upload(
            axum::extract::State(counts): axum::extract::State<Counts>,
        ) -> axum::Json<serde_json::Value> {
            counts.uploads.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({"id":"video-1"}))
        }
        async fn chat(
            axum::extract::State(counts): axum::extract::State<Counts>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            let attempt = counts.chats.fetch_add(1, Ordering::SeqCst);
            assert_eq!(body["reasoning_effort"], "max");
            if body["stream"] == true {
                return axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(
                        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hidden\",\"content\":\"visible\"}}]}\n\ndata: [DONE]\n\n",
                    ))
                    .unwrap();
            }
            if attempt >= 2 {
                return axum::response::Response::builder()
                    .status(axum::http::StatusCode::BAD_GATEWAY)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        json!({"error":{"message":"fixture failure"}}).to_string(),
                    ))
                    .unwrap();
            }
            assert!(body["messages"].as_array().unwrap().iter().any(|message| {
                message["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part["video_url"]["url"] == "ms://video-1")
                })
            }));
            axum::response::Response::builder()
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    json!({"choices":[{"message":{"role":"assistant","content":"done"}}]})
                        .to_string(),
                ))
                .unwrap()
        }
        async fn delete(
            axum::extract::State(counts): axum::extract::State<Counts>,
        ) -> axum::Json<serde_json::Value> {
            counts.deletes.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({"deleted":true}))
        }
        let counts = Counts::default();
        let app = axum::Router::new()
            .route("/v1/files", axum::routing::post(upload))
            .route("/v1/files/{id}", axum::routing::delete(delete))
            .route("/v1/chat/completions", axum::routing::post(chat))
            .with_state(counts.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client =
            MoonshotClient::new(format!("http://{address}"), "kimi-k3".into(), "key".into());
        let mut stream = client
            .chat_stream(ChatRequest {
                system: "system".into(),
                user: "user".into(),
            })
            .await
            .unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap(), "visible");
        assert!(stream.next().await.is_none());
        let response = client
            .chat_tools(
                vec![ToolMessage::FileResult {
                    call_id: "upload-1".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file: FileInput {
                        name: "clip.mp4".into(),
                        mime_type: "video/mp4".into(),
                        bytes: std::sync::Arc::new(vec![1, 2, 3]),
                        page_range: None,
                    },
                }],
                &[],
            )
            .await
            .unwrap();
        assert!(matches!(response.response, ToolChatResponse::Message(ref text) if text == "done"));
        assert_eq!(counts.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(counts.chats.load(Ordering::SeqCst), 2);
        assert_eq!(counts.deletes.load(Ordering::SeqCst), 1);

        let failed = client
            .chat_tools(
                vec![ToolMessage::FileResult {
                    call_id: "upload-2".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file: FileInput {
                        name: "failed.mp4".into(),
                        mime_type: "video/mp4".into(),
                        bytes: std::sync::Arc::new(vec![4, 5, 6]),
                        page_range: None,
                    },
                }],
                &[],
            )
            .await;
        assert!(failed.is_err(), "provider failure remains visible");
        assert_eq!(counts.uploads.load(Ordering::SeqCst), 2);
        assert_eq!(counts.chats.load(Ordering::SeqCst), 3);
        assert_eq!(
            counts.deletes.load(Ordering::SeqCst),
            2,
            "temporary video is deleted after failure too"
        );
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_moonshot_mcp_catalogue_and_call_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: a complex sibling tool breaks this provider, or escaping
    // changes the original JSON string while parsing a returned MCP call.

    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    let client = MoonshotClient::new(
        "https://unused.invalid".into(),
        "configured-model".into(),
        "never-sent".into(),
    );
    for count in [7, 128] {
        let specs = mcp_test_catalogue(count);
        for streaming in [false, true] {
            let body = client.request_body(Vec::new(), Some(&specs), streaming);
            assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
            for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
                let wire = &wire["function"];
                assert_eq!(wire["name"], spec.name);
                assert_eq!(wire["description"], spec.description);
                assert_eq!(wire["parameters"], spec.parameters);
            }
        }
    }
    assert_mcp_test_call(parse_tool_response(&json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_mcp","type":"function","function":{"name":"mcp__fixture__tool_0","arguments":mcp_test_envelope().to_string()}}]}}]})).unwrap());
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_moonshot_tool_calls_finish_and_sse_error_are_explicit() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: Moonshot stops with finish_reason=tool_calls and empty calls
    // and silently returns Message(""), or ignores an inline SSE error object.
    let whole_err = parse_tool_response(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "reasoning_content": "thinking only"
            }
        }]
    }))
    .unwrap_err();
    assert!(
        matches!(whole_err, LlmError::Protocol(ref m) if m.contains("tool_calls") && m.contains("reasoning")),
        "got {whole_err}"
    );

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let mode = Arc::new(AtomicUsize::new(0));
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post({
            let mode = Arc::clone(&mode);
            move || async move {
                let sse = if mode.fetch_add(1, Ordering::SeqCst) == 0 {
                    format!(
                        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                        json!({"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"pondering"}}]}),
                        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})
                    )
                } else {
                    format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"error":{"code":"server_error","message":"moonshot stream fault"}})
                    )
                };
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = MoonshotClient::new(format!("http://{addr}"), "kimi-k3".into(), "key".into());
    let sink = |_: &str| {};
    let stream_err = client
        .chat_tools_stream(
            vec![ToolMessage::User("go".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(stream_err, LlmError::Protocol(ref m) if m.contains("tool_calls") && m.contains("reasoning")),
        "got {stream_err}"
    );
    let sse_err = client
        .chat_tools_stream(
            vec![ToolMessage::User("go".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .unwrap_err();
    srv.abort();
    assert!(
        sse_err.is_transient(),
        "server_error should be transient: {sse_err}"
    );
    assert!(
        sse_err.to_string().contains("moonshot stream fault"),
        "got {sse_err}"
    );
}
