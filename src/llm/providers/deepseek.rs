//! DeepSeek provider (REQ-PAP-334, DET-PAP-329).
//!
//! Dedicated Chat Completions adapter. Do not reuse openai, anthropic, xai,
//! gemini, or moonshot clients: DeepSeek's thinking object, mandatory CoT
//! replay, Flash Files API, and Pro image refusal are provider-specific.

use base64::Engine;
use futures::StreamExt;
use serde_json::json;

use super::{
    ChatRequest, FileInput, LlmClient, LlmError, TokenStream, TokenUsage, ToolCall,
    ToolChatResponse, ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};
use std::sync::Arc;

#[path = "deepseek/application.rs"]
pub(crate) mod application;
#[path = "deepseek/session.rs"]
mod session;

#[cfg(not(test))]
const INLINE_IMAGE_LIMIT: usize = 32 * 1024 * 1024;
#[cfg(test)]
const INLINE_IMAGE_LIMIT: usize = 64;
const REQUEST_BODY_LIMIT: usize = 48 * 1024 * 1024;
const MAX_TOKENS: u64 = 384_000;
const DOCUMENT_TOOL_GUIDANCE: &str = "\n\nDeepSeek document-tool workflow: The newest user request is the task; prior completed requests are history, never pending edits. For document-specific work, inspect the current document using native get_outline/read_element calls. If the newest request asks for an edit, execute it with native document tools in this turn, preserve existing content for append-only requests, and verify the final content using native reads before claiming completion. A prose claim, an earlier turn, or printed tool syntax does not execute an edit. For discussion-only questions, answer without writing. If you cannot perform the requested edit, say so honestly; never claim an update without a successful native edit and verified final content.";
const FLASH_IMAGE_TYPES: &[&str] = &["image/jpeg", "image/png", "image/gif", "image/webp"];

pub struct DeepSeekClient {
    base_url: String,
    model: String,
    api_key: String,
    thinking_level: Option<String>,
    context_window: Option<u64>,
    http: reqwest::Client,
    session: Option<Arc<session::Session>>,
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_deepseek_generation_deadline() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: this adapter bypasses the shared generation deadline.
    let client = DeepSeekClient::new(String::new(), String::new(), String::new());
    crate::llm::generation_deadline_tests::assert_two_hour_stream(client.http).await;
}

impl DeepSeekClient {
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

    fn allows_images(&self) -> bool {
        self.model != "deepseek-v4-pro"
    }

    fn completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url.trim_end_matches('/'))
    }

    fn files_url(&self) -> String {
        format!("{}/files", self.base_url.trim_end_matches('/'))
    }

    fn thinking_effort(&self) -> &str {
        match self.thinking_level.as_deref() {
            Some("none" | "low" | "high" | "max") => self.thinking_level.as_deref().unwrap(),
            Some(_) | None => "max",
        }
    }

    fn request_body(
        &self,
        mut messages: Vec<serde_json::Value>,
        tools: Option<&[ToolSpec]>,
        stream: bool,
    ) -> serde_json::Value {
        // REQ-PAP-021 / REQ-PAP-334, DET-PAP-329: strengthen document
        // workflow delivery without forcing tool choice or rewriting native history.
        if tools.is_some_and(|tools| tools.iter().any(|tool| tool.name == "get_outline")) {
            for message in &mut messages {
                if message["role"] == "system" {
                    if let Some(text) = message["content"].as_str() {
                        if !text.contains(DOCUMENT_TOOL_GUIDANCE) {
                            message["content"] = json!(format!("{text}{DOCUMENT_TOOL_GUIDANCE}"));
                        }
                    }
                }
            }
        }
        let effort = self.thinking_effort();
        let thinking_type = if effort == "none" {
            "disabled"
        } else {
            "enabled"
        };
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "thinking": {"type": thinking_type},
            "reasoning_effort": effort,
            "max_tokens": MAX_TOKENS,
            "stream": stream,
        });
        if stream {
            body["stream_options"] = json!({ "include_usage": true });
        }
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
            body["tool_choice"] = json!("auto");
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
                let message = format!("cannot reach the DeepSeek API: {error}");
                crate::llm::dispatched_http_send_error(error, message)
            })?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        Err(map_provider_error(status, &text))
    }

    async fn upload_image(&self, file: &FileInput) -> Result<String, LlmError> {
        let part = crate::llm::multipart_file(file)
            .mime_str(&file.mime_type)
            .map_err(|error| {
                LlmError::Protocol(format!("invalid DeepSeek image MIME type: {error}"))
            })?;
        let form = reqwest::multipart::Form::new()
            .text("purpose", "user_data")
            .part("file", part);
        let response = self
            .http
            .post(self.files_url())
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|error| {
                let message = format!("cannot upload image to DeepSeek: {error}");
                crate::llm::dispatched_http_send_error(error, message)
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            LlmError::Protocol(format!("cannot read DeepSeek file response: {error}"))
        })?;
        if !status.is_success() {
            return Err(map_provider_error(status, &text));
        }
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| value["id"].as_str().map(str::to_owned))
            .ok_or_else(|| LlmError::Protocol("DeepSeek file upload returned no file id".into()))
    }

    async fn delete_file(&self, file_id: &str) -> Result<(), LlmError> {
        // A failed chat turn can leave the generation client's keep-alive
        // connection unusable; cleanup must not depend on that pool.
        let http = crate::http_client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(30))
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|error| {
                LlmError::Protocol(format!("cannot build DeepSeek cleanup client: {error}"))
            })?;
        let response = http
            .delete(format!("{}/{file_id}", self.files_url()))
            .bearer_auth(&self.api_key)
            .send()
            .await
            .map_err(|error| {
                let message = format!("cannot delete temporary DeepSeek file: {error}");
                crate::llm::dispatched_http_send_error(error, message)
            })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(LlmError::Unavailable(format!(
                "DeepSeek temporary file cleanup returned {}",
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
        for message in messages {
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
                    let part = match self.map_image(&file, &output, &uploaded).await {
                        Ok(part) => part,
                        Err(error) => {
                            self.cleanup(&uploaded).await;
                            return Err(error);
                        }
                    };
                    if let Some(id) = part.get("file_id").and_then(|value| value.as_str()) {
                        uploaded.push(id.to_owned());
                    }
                    output.push(json!({
                        "role":"user",
                        "content":[
                            {"type":"text", "text":format!("Papyrus approved and attached '{}'.", file.name)},
                            part
                        ]
                    }));
                }
            }
        }
        Ok((output, uploaded))
    }

    async fn map_image(
        &self,
        file: &FileInput,
        output: &[serde_json::Value],
        _uploaded: &[String],
    ) -> Result<serde_json::Value, LlmError> {
        if !self.allows_images() {
            return Err(LlmError::Inference(format!(
                "DeepSeek V4 Pro cannot attach images; '{}' was not sent",
                file.name
            )));
        }
        if !FLASH_IMAGE_TYPES.contains(&file.mime_type.as_str()) {
            return Err(LlmError::Inference(format!(
                "DeepSeek cannot attach '{}' ({})",
                file.name, file.mime_type
            )));
        }
        let current_body = serde_json::to_vec(output)
            .map(|bytes| bytes.len())
            .unwrap_or(0);
        if image_needs_upload(file.bytes.len(), current_body, &file.mime_type) {
            let id = self.upload_image(file).await?;
            return Ok(json!({"type":"file", "file_id": id}));
        }
        let data = base64::engine::general_purpose::STANDARD.encode(file.bytes.as_ref());
        Ok(json!({
            "type":"image_url",
            "image_url":{"url":format!("data:{};base64,{data}", file.mime_type)}
        }))
    }

    async fn cleanup(&self, uploaded: &[String]) {
        for file_id in uploaded {
            if self.delete_file(file_id).await.is_err() {
                let _ = self.delete_file(file_id).await;
            }
        }
    }
}

struct PendingDeletes {
    client: DeepSeekClient,
    ids: Vec<String>,
}

impl Drop for PendingDeletes {
    fn drop(&mut self) {
        if self.ids.is_empty() {
            return;
        }
        let client = self.client.clone_client();
        let ids = std::mem::take(&mut self.ids);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                client.cleanup(&ids).await;
            });
        }
    }
}

impl PendingDeletes {
    fn disarm(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ids)
    }
}

fn image_needs_upload(bytes: usize, current_body: usize, mime: &str) -> bool {
    bytes > INLINE_IMAGE_LIMIT
        || current_body.saturating_add(inline_image_overhead(bytes, mime)) > REQUEST_BODY_LIMIT
}

fn inline_image_overhead(bytes: usize, mime: &str) -> usize {
    format!("data:{mime};base64,").len() + bytes.div_ceil(3) * 4
}

/// DET-PAP-403: busy, rate-limited and server-error answers are marked
/// temporary; a content-policy refusal never is.
fn map_provider_error(status: reqwest::StatusCode, text: &str) -> LlmError {
    match classify_provider_error(status, text) {
        refusal @ LlmError::Inference(_) => refusal,
        error => LlmError::transient_if(status, error),
    }
}

fn classify_provider_error(status: reqwest::StatusCode, text: &str) -> LlmError {
    let parsed = serde_json::from_str::<serde_json::Value>(text).ok();
    let message = parsed
        .as_ref()
        .and_then(|value| value["error"]["message"].as_str())
        .unwrap_or(text);
    let code = parsed
        .as_ref()
        .and_then(|value| {
            value["error"]["code"]
                .as_str()
                .or_else(|| value["error"]["type"].as_str())
        })
        .unwrap_or("");
    let combined = format!("{code} {message}").to_ascii_lowercase();
    if status.as_u16() == 401 {
        LlmError::Unavailable("DeepSeek rejected the API key.".into())
    } else if status.as_u16() == 402 {
        LlmError::Unavailable("DeepSeek reports insufficient account balance.".into())
    } else if status.as_u16() == 429 {
        LlmError::Unavailable("DeepSeek is rate-limiting this request. Wait and try again.".into())
    } else if status.as_u16() == 503 {
        LlmError::Unavailable("DeepSeek is temporarily unavailable.".into())
    } else if combined.contains("content_filter") || combined.contains("content filter") {
        LlmError::Inference("DeepSeek refused this request because of its content policy.".into())
    } else if combined.contains("aborted") {
        LlmError::Unavailable("DeepSeek aborted the request.".into())
    } else {
        LlmError::Unavailable(format!("DeepSeek returned {status}: {message}"))
    }
}

fn parse_tool_response(value: &serde_json::Value) -> Result<ToolChatResponse, LlmError> {
    let message = value["choices"]
        .get(0)
        .and_then(|choice| choice.get("message"))
        .ok_or_else(|| LlmError::Protocol("DeepSeek response has no assistant message".into()))?;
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
                    .ok_or_else(|| LlmError::Protocol("DeepSeek tool call has no id".into()))?;
                let name = raw["function"]["name"]
                    .as_str()
                    .ok_or_else(|| LlmError::Protocol("DeepSeek tool call has no name".into()))?;
                let arguments = raw["function"]["arguments"].as_str().unwrap_or("{}");
                calls.push(ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    arguments: serde_json::from_str(arguments).map_err(|error| {
                        LlmError::Protocol(format!("invalid DeepSeek function arguments: {error}"))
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
            "DeepSeek stopped for {reason} without any tool calls (received: {received})"
        )));
    }
    Ok(ToolChatResponse::Message(
        message["content"].as_str().unwrap_or_default().to_owned(),
    ))
}

/// DeepSeek states usage beside `choices`. Cached tokens live under
/// `prompt_tokens_details.cached_tokens`, else `prompt_cache_hit_tokens`
/// (DET-PAP-329). Missing or malformed usage is never estimated.
pub(crate) fn parse_usage(value: &serde_json::Value) -> Option<TokenUsage> {
    let usage = &value["usage"];
    TokenUsage::from_fields(
        usage,
        "prompt_tokens",
        "completion_tokens",
        Some("total_tokens"),
        super::token_count(&usage["prompt_tokens_details"], "cached_tokens")
            .or_else(|| super::token_count(usage, "prompt_cache_hit_tokens")),
    )
}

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
        .map_err(|error| LlmError::Protocol(format!("invalid DeepSeek SSE JSON: {error}")))
}

fn sse_content(line: &str) -> Result<Option<String>, LlmError> {
    let Some(value) = sse_value(line)? else {
        return Ok(None);
    };
    if let Some(error) = value.get("error") {
        return Err(map_provider_error(
            reqwest::StatusCode::BAD_REQUEST,
            &error.to_string(),
        ));
    }
    Ok(value["choices"]
        .get(0)
        .and_then(|choice| choice["delta"]["content"].as_str())
        .filter(|content| !content.is_empty())
        .map(str::to_owned))
}

#[derive(Default)]
pub(crate) struct ChunkAssembler {
    content: String,
    reasoning: String,
    calls: Vec<(String, String, String)>,
    usage: Option<serde_json::Value>,
    finish_reason: Option<String>,
}

impl ChunkAssembler {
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
impl LlmClient for DeepSeekClient {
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
        format!("deepseek/{}", self.model)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn context_window(&self) -> Option<u64> {
        self.context_window
    }

    fn with_thinking_override(&self, level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
        let coerced = level.map(|level| match level {
            "none" | "low" | "high" | "max" => level.to_string(),
            _ => "max".to_string(),
        });
        Some(Arc::new(self.clone_with_thinking(coerced)))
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
                        yield Err(LlmError::transient(LlmError::Protocol(format!("cannot read DeepSeek stream: {error}"))));
                        return;
                    }
                }
                while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    let line = match std::str::from_utf8(&line) {
                        Ok(line) => line.trim_end_matches(['\r', '\n']),
                        Err(error) => {
                            yield Err(LlmError::Protocol(format!("invalid UTF-8 in DeepSeek stream: {error}")));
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
                        yield Err(LlmError::Protocol(format!("invalid UTF-8 in DeepSeek stream: {error}")));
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
        fn discard(_: &str) {}
        self.chat_tools_stream(messages, tools, ToolStreamSinks::output_only(&discard))
            .await
    }

    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let native_history = self.session.as_ref().map(|_| messages.clone());
        let (mut messages, uploaded) = self.map_messages(messages).await?;
        if let Some(session) = &self.session {
            session.prepend(&mut messages)?;
        }
        let uploaded_ids = uploaded.clone();
        let mut pending = PendingDeletes {
            client: self.clone_client(),
            ids: uploaded,
        };
        let result = async {
            let body = self.request_body(messages, Some(tools), true);
            let response = self.send_json(body).await?;
            let mut assembler = ChunkAssembler::default();
            let mut bytes = response.bytes_stream();
            let mut buffer = Vec::new();
            let digest = |line: &str, assembler: &mut ChunkAssembler| -> Result<(), LlmError> {
                if let Some(value) = sse_value(line)? {
                    if value.get("error").is_some() {
                        let code = value["error"]["code"]
                            .as_str()
                            .or_else(|| value["error"]["type"].as_str())
                            .unwrap_or_default();
                        let status = if crate::llm::transient_error_kind(code) {
                            reqwest::StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            reqwest::StatusCode::BAD_REQUEST
                        };
                        return Err(map_provider_error(status, &value.to_string()));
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
                        "cannot read DeepSeek stream: {error}"
                    )))
                })?;
                buffer.extend_from_slice(&chunk);
                while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    let line = std::str::from_utf8(&line)
                        .map_err(|error| {
                            LlmError::Protocol(format!("invalid UTF-8 in DeepSeek stream: {error}"))
                        })?
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    digest(&line, &mut assembler)?;
                }
            }
            if !buffer.is_empty() {
                let line = std::str::from_utf8(&buffer)
                    .map_err(|error| {
                        LlmError::Protocol(format!("invalid UTF-8 in DeepSeek stream: {error}"))
                    })?
                    .trim()
                    .to_string();
                digest(&line, &mut assembler)?;
            }
            let value = assembler.finish();
            let response = parse_tool_response(&value)?;
            if let (Some(session), Some(history)) = (&self.session, &native_history) {
                session.record_response(history, &value["choices"][0]["message"])?;
            }
            Ok(ToolChatStep::new(response, parse_usage(&value)))
        }
        .await;
        self.cleanup(&uploaded_ids).await;
        pending.disarm();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_968_deepseek_marks_temporary_failures() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
        // COUNTEREXAMPLE: a busy DeepSeek answer is not marked temporary, or
        // a refused request (400, 401) is.
        for (status, temporary) in crate::llm::UT_PAP_968_STATUSES {
            let base = crate::llm::status_endpoint(status).await;
            let client = DeepSeekClient::new(base, "deepseek-chat".into(), "key".into());
            let error = client
                .chat_tools(vec![ToolMessage::User("hello".into())], &[])
                .await
                .expect_err("scripted failure");
            assert_eq!(error.is_transient(), temporary, "{status}: {error}");
        }
    }

    #[tokio::test]
    async fn ut_pap_968_deepseek_sse_transient_error_is_retryable() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
        // COUNTEREXAMPLE: DeepSeek inline SSE server_error/overloaded_error is
        // mapped as non-transient HTTP 400 and drops retryability, or inline
        // invalid_request_error is marked transient.
        let code = Arc::new(std::sync::Mutex::new("server_error"));
        let code_for_route = Arc::clone(&code);
        let app = axum::Router::new().route(
            "/chat/completions",
            axum::routing::post(move || {
                let code_for_route = Arc::clone(&code_for_route);
                async move {
                    let kind = *code_for_route.lock().unwrap();
                    let body = format!(
                        "data: {}\n\n",
                        json!({"error": {"code": kind, "message": format!("stream {kind}")}})
                    );
                    axum::response::Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from(body))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client =
            DeepSeekClient::new(format!("http://{addr}"), "deepseek-chat".into(), "k".into());
        let sink = |_: &str| {};

        for (kind, expected) in [("server_error", true), ("invalid_request_error", false)] {
            *code.lock().unwrap() = kind;
            let err = client
                .chat_tools_stream(
                    vec![ToolMessage::User("hello".into())],
                    &[],
                    ToolStreamSinks::output_only(&sink),
                )
                .await
                .expect_err(kind);
            assert_eq!(err.is_transient(), expected, "{kind}: {err}");
        }
        server.abort();
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn client() -> DeepSeekClient {
        DeepSeekClient::new(
            "https://api.deepseek.com".into(),
            "deepseek-flash".into(),
            "secret".into(),
        )
    }

    fn tool_spec() -> ToolSpec {
        ToolSpec {
            name: "read".into(),
            description: "Read".into(),
            parameters: json!({"type":"object"}),
        }
    }

    fn png() -> FileInput {
        FileInput {
            name: "figure.png".into(),
            mime_type: "image/png".into(),
            bytes: std::sync::Arc::new(vec![1, 2, 3]),
            page_range: None,
        }
    }

    #[test]
    fn ut_pap_603_document_tools_deliver_native_workflow_without_rewriting_history() {
        // CONFORMANCE: REQ-PAP-021 / UT-PAP-603
        // COUNTEREXAMPLE: the relaunch response claims an append without any
        // native call, or guidance preparation rewrites history/CoT/schema,
        // forces required choice, disables thinking, or affects non-document chat.
        let guidance = "\n\nDeepSeek document-tool workflow: The newest user request is the task; prior completed requests are history, never pending edits. For document-specific work, inspect the current document using native get_outline/read_element calls. If the newest request asks for an edit, execute it with native document tools in this turn, preserve existing content for append-only requests, and verify the final content using native reads before claiming completion. A prose claim, an earlier turn, or printed tool syntax does not execute an edit. For discussion-only questions, answer without writing. If you cannot perform the requested edit, say so honestly; never claim an update without a successful native edit and verified final content.";
        let specs = [
            ToolSpec {
                name: "get_outline".into(),
                description: "Current native outline".into(),
                parameters: json!({"type":"object","properties":{},"additionalProperties":false}),
            },
            ToolSpec {
                name: "append_document".into(),
                description: "Append at root".into(),
                parameters: json!({"type":"object","properties":{"html":{"type":"string"}},"required":["html"],"additionalProperties":false}),
            },
        ];
        let history = vec![
            json!({"role":"user","content":[{"type":"text","text":"Original task"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AQID","detail":"auto"}}]}),
            json!({"role":"assistant","content":null,"reasoning_content":"private exact CoT","tool_calls":[{"id":"native-1","type":"function","function":{"name":"append_document","arguments":"{\"html\":\"<p>FIRST</p>\"}"}}]}),
            json!({"role":"tool","tool_call_id":"native-1","content":"{\"applied\":true}"}),
            json!({"role":"user","content":"Preserve FIRST. Append NEXT."}),
        ];
        for stream in [false, true] {
            for effort in ["none", "low", "high", "max"] {
                for system in [
                    None,
                    Some(json!({"role":"system","content":"Existing policy"})),
                    Some(
                        json!({"role":"system","content":[{"type":"text","text":"Structured policy"}]}),
                    ),
                ] {
                    for catalogue in [None, Some(&[][..]), Some(&specs[1..]), Some(&specs[..])] {
                        let mut messages = history.clone();
                        if let Some(system) = system.clone() {
                            messages.insert(0, system);
                        }
                        let client = client().clone_with_thinking(Some(effort.into()));
                        let mut expected = messages.clone();
                        if catalogue
                            .is_some_and(|tools| tools.iter().any(|t| t.name == "get_outline"))
                        {
                            for message in &mut expected {
                                if message["role"] == "system" {
                                    if let Some(text) = message["content"].as_str() {
                                        message["content"] = json!(format!("{text}{guidance}"));
                                    }
                                }
                            }
                        }
                        let body = client.request_body(messages, catalogue, stream);
                        let mut expected_body = json!({"model":"deepseek-flash","messages":expected,"thinking":{"type":if effort=="none" {"disabled"} else {"enabled"}},"reasoning_effort":effort,"max_tokens":384000,"stream":stream});
                        if stream {
                            expected_body["stream_options"] = json!({"include_usage":true});
                        }
                        if let Some(tools) = catalogue {
                            expected_body["tools"] = json!(tools.iter().map(|t|json!({"type":"function","function":{"name":t.name,"description":t.description,"parameters":t.parameters}})).collect::<Vec<_>>());
                            expected_body["tool_choice"] = json!("auto");
                        }
                        assert_eq!(
                            body, expected_body,
                            "stream={stream} effort={effort} system={system:?}"
                        );
                        let prepared = body["messages"].as_array().unwrap().clone();
                        assert_eq!(
                            client.request_body(prepared, catalogue, stream),
                            body,
                            "guidance must occur once"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn ut_pap_603_request_body_pins_thinking_tools_and_omits_sampling() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: a request omits max_tokens 384000, thinking control,
        // or tool_choice auto, sends sampling knobs, or an illegal override
        // keeps a non-max effort.
        let body = client().request_body(
            vec![json!({"role":"user", "content":"hello"})],
            Some(&[tool_spec()]),
            true,
        );
        assert_eq!(body["model"], "deepseek-flash");
        assert_eq!(body["max_tokens"], MAX_TOKENS);
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["reasoning_effort"], "max");
        for fixed in [
            "temperature",
            "top_p",
            "n",
            "presence_penalty",
            "frequency_penalty",
        ] {
            assert!(body.get(fixed).is_none(), "{fixed} must stay absent");
        }

        let none = client()
            .clone_with_thinking(Some("none".into()))
            .request_body(vec![json!({"role":"user", "content":"hello"})], None, true);
        assert_eq!(none["thinking"]["type"], "disabled");
        assert_eq!(none["reasoning_effort"], "none");
        assert!(none.get("tool_choice").is_none());

        let yaml_max = DeepSeekClient::new(
            "https://api.deepseek.com".into(),
            "deepseek-v4-pro".into(),
            "secret".into(),
        )
        .with_thinking_level(Some("max".into()));
        assert_eq!(
            yaml_max.request_body(vec![json!({"role":"user","content":"hi"})], None, false)
                ["reasoning_effort"],
            "max"
        );

        assert_eq!(
            client().with_thinking_override(Some("low")).unwrap().name(),
            "deepseek/deepseek-flash"
        );
        let illegal = client().clone_with_thinking(Some("medium".into()));
        assert_eq!(
            illegal.request_body(vec![json!({"role":"user","content":"hi"})], None, true)
                ["reasoning_effort"],
            "max"
        );
        let coerced = client().clone_with_thinking(Some("ultra".into()));
        assert_eq!(
            coerced.request_body(vec![json!({"role":"user","content":"hi"})], None, true)
                ["reasoning_effort"],
            "max"
        );
    }

    #[test]
    fn ut_pap_603_sse_yields_content_not_reasoning_and_tools_keep_cot() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: the sink displays reasoning_content, or a later
        // tools request drops prior CoT so DeepSeek would answer 400.
        assert_eq!(
            sse_content(
                r#"data: {"choices":[{"delta":{"reasoning_content":"private","content":"answer"}}]}"#
            )
            .unwrap()
            .as_deref(),
            Some("answer")
        );
        assert_eq!(sse_content("data: [DONE]").unwrap(), None);
        assert_eq!(
            sse_content(r#"data: {"choices":[{"delta":{"reasoning_content":"hidden"}}]}"#).unwrap(),
            None
        );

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
        assert_eq!(
            calls[0].meta.as_ref().unwrap()["reasoning_content"],
            "private"
        );
    }

    #[tokio::test]
    async fn ut_pap_603_later_tools_request_replays_reasoning_content() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: dropping reasoning_content on a later tools request
        // is accepted, which is the protocol failure DeepSeek answers 400 for.
        let assistant = json!({
            "role":"assistant",
            "content":null,
            "reasoning_content":"preserved-cot",
            "tool_calls":[
                {"id":"c1","type":"function","function":{"name":"read","arguments":"{}"}}
            ]
        });
        let (messages, uploaded) = client()
            .map_messages(vec![
                ToolMessage::AssistantToolCalls(vec![ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({}),
                    meta: Some(assistant.clone()),
                }]),
                ToolMessage::ToolResult {
                    call_id: "c1".into(),
                    name: "read".into(),
                    content: "ok".into(),
                },
            ])
            .await
            .unwrap();
        assert!(uploaded.is_empty());
        assert_eq!(messages[0]["reasoning_content"], "preserved-cot");
        assert!(
            messages
                .iter()
                .any(|message| message.get("reasoning_content") == Some(&json!("preserved-cot"))),
            "later tools request must replay prior CoT"
        );
        let dropped = json!({
            "role":"assistant",
            "content":null,
            "tool_calls": messages[0]["tool_calls"].clone()
        });
        assert!(
            dropped.get("reasoning_content").is_none(),
            "the counterexample payload omits CoT"
        );
        assert_ne!(
            messages[0], dropped,
            "dropping reasoning_content on a later tools request must fail the assertion"
        );
    }

    #[tokio::test]
    async fn ut_pap_603_flash_inlines_images_and_pro_refuses_without_files() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: Flash always uploads, Pro calls /files, or an
        // unsupported type reaches the network.
        let (messages, uploaded) = client()
            .map_messages(vec![ToolMessage::FileResult {
                call_id: "u1".into(),
                name: "upload_file".into(),
                content: "approved".into(),
                file: png(),
            }])
            .await
            .unwrap();
        assert!(uploaded.is_empty());
        assert_eq!(messages[1]["content"][1]["type"], "image_url");
        assert_eq!(
            messages[1]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AQID"
        );

        assert!(image_needs_upload(INLINE_IMAGE_LIMIT + 1, 0, "image/png"));
        assert!(image_needs_upload(16, REQUEST_BODY_LIMIT, "image/jpeg"));
        assert!(!image_needs_upload(16, 0, "image/webp"));

        let pro = DeepSeekClient::new(
            "https://api.deepseek.com".into(),
            "deepseek-v4-pro".into(),
            "secret".into(),
        );
        let refused = pro
            .map_messages(vec![ToolMessage::FileResult {
                call_id: "u1".into(),
                name: "upload_file".into(),
                content: "approved".into(),
                file: png(),
            }])
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("DeepSeek V4 Pro"), "{refused}");
    }

    #[test]
    fn ut_pap_603_usage_nested_flat_and_absent() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: usage is estimated, or nested cached_tokens loses to
        // a missing flat field.
        let nested = parse_usage(&json!({"usage":{
            "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14,
            "prompt_tokens_details": {"cached_tokens": 7}
        }}))
        .unwrap();
        assert_eq!(nested.input, Some(10));
        assert_eq!(nested.output, Some(4));
        assert_eq!(nested.total, Some(14));
        assert_eq!(nested.cached, Some(7));

        let flat = parse_usage(&json!({"usage":{
            "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14,
            "prompt_cache_hit_tokens": 3
        }}))
        .unwrap();
        assert_eq!(flat.cached, Some(3));

        let both = parse_usage(&json!({"usage":{
            "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14,
            "prompt_cache_hit_tokens": 3,
            "prompt_tokens_details": {"cached_tokens": 8}
        }}))
        .unwrap();
        assert_eq!(both.cached, Some(8), "nested cached_tokens wins");

        assert!(parse_usage(&json!({"choices":[]})).is_none());
        assert!(parse_usage(&json!({"usage":{"prompt_tokens":"nope"}})).is_none());
    }

    #[test]
    fn ut_pap_603_named_english_errors() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: 401/402/429/503/content_filter/aborted keep a raw
        // status dump instead of DeepSeek-named English copy.
        assert!(map_provider_error(reqwest::StatusCode::UNAUTHORIZED, "")
            .to_string()
            .contains("DeepSeek rejected the API key."));
        assert!(
            map_provider_error(reqwest::StatusCode::PAYMENT_REQUIRED, "")
                .to_string()
                .contains("DeepSeek reports insufficient account balance.")
        );
        assert!(
            map_provider_error(reqwest::StatusCode::TOO_MANY_REQUESTS, "")
                .to_string()
                .contains("DeepSeek is rate-limiting this request.")
        );
        assert!(
            map_provider_error(reqwest::StatusCode::SERVICE_UNAVAILABLE, "")
                .to_string()
                .contains("DeepSeek is temporarily unavailable.")
        );
        assert!(map_provider_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"code":"content_filter","message":"filtered"}}"#
        )
        .to_string()
        .contains("content policy"));
        assert!(map_provider_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"aborted by caller"}}"#
        )
        .to_string()
        .contains("aborted"));
    }

    #[tokio::test]
    async fn ut_pap_604_visible_finalization_preserves_received_native_exchange_on_rebind() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-604
        // COUNTEREXAMPLE: production visible-only finalization erases native
        // ids/arguments/results/CoT, a stale response replaces durable truth,
        // or interruption replays private operations as completed history.
        for legacy in [false, true] {
            let seen = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
            async fn chat(
                axum::extract::State(seen): axum::extract::State<
                    Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
                >,
                axum::Json(body): axum::Json<serde_json::Value>,
            ) -> axum::response::Response {
                let index = seen.lock().unwrap().len();
                seen.lock().unwrap().push(body);
                let delta = if index == 0 {
                    json!({"role":"assistant","reasoning_content":"call-cot","tool_calls":[{"index":0,"id":"native-call","type":"function","function":{"name":"read","arguments":"{\"id\":\"value\"}"}}]})
                } else {
                    json!({"role":"assistant","reasoning_content":"final-cot","content":"Native completion"})
                };
                let frames = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    json!({"choices":[{"index":0,"delta":delta}]}),
                    json!({"choices":[{"index":0,"delta":{},"finish_reason":if index==0 {"tool_calls"} else {"stop"}}]})
                );
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(frames))
                    .unwrap()
            }
            let app = axum::Router::new()
                .route("/chat/completions", axum::routing::post(chat))
                .with_state(seen.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let client = DeepSeekClient::new(
                format!("http://{address}"),
                "deepseek-flash".into(),
                "key".into(),
            );
            let root = tempfile::tempdir().unwrap();
            let scope = super::super::ConversationScope {
                profile_dir: root.path(),
                document_id: "actual-visible-finalizer",
            };
            let mut canonical = if legacy {
                vec![
                    ToolMessage::User("old".into()),
                    ToolMessage::Assistant("old completion".into()),
                ]
            } else {
                vec![]
            };
            if legacy {
                let old = client
                    .bind_conversation(scope, &canonical)
                    .await
                    .unwrap()
                    .unwrap();
                old.client.finish_context_history(&canonical).unwrap();
            }
            let bound = client
                .bind_conversation(scope, &canonical)
                .await
                .unwrap()
                .unwrap();
            let mut turn = vec![
                ToolMessage::System("fresh policy".into()),
                ToolMessage::User("current".into()),
            ];
            let ToolChatResponse::Calls(calls) = bound
                .client
                .chat_tools(turn.clone(), &[tool_spec()])
                .await
                .unwrap()
                .response
            else {
                panic!("native call")
            };
            turn.push(ToolMessage::AssistantToolCalls(calls));
            turn.push(ToolMessage::ToolResult {
                call_id: "native-call".into(),
                name: "read".into(),
                content: "actual result".into(),
            });
            assert!(
                matches!(bound.client.chat_tools(turn,&[tool_spec()]).await.unwrap().response,ToolChatResponse::Message(ref s) if s=="Native completion")
            );
            canonical.extend([
                ToolMessage::User("current".into()),
                ToolMessage::Assistant("Native completion".into()),
            ]);
            bound.client.finish_context_history(&canonical).unwrap();
            drop(bound);
            let relaunched = client
                .bind_conversation(scope, &canonical)
                .await
                .unwrap()
                .unwrap();
            let next = vec![
                ToolMessage::System("new policy".into()),
                ToolMessage::User("reopened".into()),
            ];
            relaunched
                .client
                .chat_tools(next.clone(), &[tool_spec()])
                .await
                .unwrap();
            let mut expected = if legacy {
                vec![
                    json!({"role":"user","content":"old"}),
                    json!({"role":"assistant","content":"old completion"}),
                ]
            } else {
                vec![]
            };
            expected.extend([
                json!({"role":"user","content":"current"}),
                json!({"role":"assistant","content":null,"reasoning_content":"call-cot","tool_calls":[{"id":"native-call","type":"function","function":{"name":"read","arguments":"{\"id\":\"value\"}"}}]}),
                json!({"role":"tool","tool_call_id":"native-call","content":"actual result"}),
                json!({"role":"assistant","content":"Native completion","reasoning_content":"final-cot"})
            ]);
            let mut request = vec![json!({"role":"system","content":"new policy"})];
            request.extend(expected);
            request.push(json!({"role":"user","content":"reopened"}));
            assert_eq!(
                seen.lock().unwrap()[2]["messages"],
                json!(request),
                "legacy={legacy}: finalizer must preserve the actual exchange"
            );
            // An unfinished bound request reconstructs only canonical prose.
            let interrupted = client
                .bind_conversation(scope, &canonical)
                .await
                .unwrap()
                .unwrap();
            interrupted
                .client
                .chat_tools(next.clone(), &[tool_spec()])
                .await
                .unwrap();
            let prose = seen.lock().unwrap()[3]["messages"]
                .as_array()
                .unwrap()
                .clone();
            assert!(prose
                .iter()
                .all(|m| m.get("reasoning_content").is_none() && m.get("tool_calls").is_none()));
            assert_eq!(prose.last().unwrap()["content"], "reopened");
            // A canonical correction must defeat a stale private completion.
            let mut corrected = canonical.clone();
            *corrected.last_mut().unwrap() =
                ToolMessage::Assistant("Corrected durable answer".into());
            interrupted
                .client
                .finish_context_history(&corrected)
                .unwrap();
            let repaired = client
                .bind_conversation(scope, &corrected)
                .await
                .unwrap()
                .unwrap();
            repaired
                .client
                .chat_tools(next, &[tool_spec()])
                .await
                .unwrap();
            let request = seen.lock().unwrap()[4]["messages"]
                .as_array()
                .unwrap()
                .clone();
            assert!(request
                .iter()
                .all(|m| m.get("reasoning_content").is_none() && m.get("tool_calls").is_none()));
            assert_eq!(
                request[request.len() - 2]["content"],
                "Corrected durable answer"
            );
        }
    }

    #[tokio::test]
    async fn ut_pap_603_streams_tools_and_maps_401() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: reasoning deltas reach the sink, usage is guessed,
        // or 401 is not mapped to DeepSeek-named copy.
        async fn chat(axum::Json(body): axum::Json<serde_json::Value>) -> axum::response::Response {
            assert_eq!(body["max_tokens"], MAX_TOKENS);
            assert_eq!(body["stream"], true);
            assert_eq!(body["stream_options"]["include_usage"], true);
            assert_eq!(body["tool_choice"], "auto");
            assert_eq!(body["thinking"]["type"], "enabled");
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
                       "usage":{"prompt_tokens":12,"completion_tokens":8,"total_tokens":20,"prompt_tokens_details":{"cached_tokens":4}}}),
            ] {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        let app = axum::Router::new().route("/chat/completions", axum::routing::post(chat));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = DeepSeekClient::new(
            format!("http://{address}"),
            "deepseek-flash".into(),
            "key".into(),
        );
        let seen = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |text: &str| seen.lock().unwrap().push(text.to_string());
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[tool_spec()],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("streamed step");
        assert_eq!(seen.lock().unwrap().as_slice(), ["On ", "it."]);
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("calls")
        };
        assert_eq!(
            calls[0].meta.as_ref().unwrap()["reasoning_content"],
            "private"
        );
        assert_eq!(step.usage.unwrap().cached, Some(4));

        async fn unauthorized() -> axum::response::Response {
            axum::response::Response::builder()
                .status(axum::http::StatusCode::UNAUTHORIZED)
                .body(axum::body::Body::from(r#"{"error":{"message":"bad key"}}"#))
                .unwrap()
        }
        let app = axum::Router::new().route("/chat/completions", axum::routing::post(unauthorized));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = DeepSeekClient::new(
            format!("http://{address}"),
            "deepseek-flash".into(),
            "bad".into(),
        );
        let error = match client
            .chat_stream(ChatRequest {
                system: "s".into(),
                user: "u".into(),
            })
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("401 must fail before a stream is returned"),
        };
        assert!(error.to_string().contains("DeepSeek rejected the API key."));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ut_pap_603_flash_files_cleanup_and_pro_skips_files() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-603
        // COUNTEREXAMPLE: Flash leaves a remote file id after success or
        // failure, or Pro issues a /files call for a refused image.
        #[derive(Clone, Default)]
        struct Counts {
            uploads: std::sync::Arc<AtomicUsize>,
            chats: std::sync::Arc<AtomicUsize>,
            deletes: std::sync::Arc<AtomicUsize>,
        }
        async fn upload(
            axum::extract::State(counts): axum::extract::State<Counts>,
        ) -> axum::Json<serde_json::Value> {
            let n = counts.uploads.fetch_add(1, Ordering::SeqCst) + 1;
            axum::Json(json!({"id": format!("file-api-{n}")}))
        }
        async fn chat(
            axum::extract::State(counts): axum::extract::State<Counts>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            counts.chats.fetch_add(1, Ordering::SeqCst);
            assert_eq!(body["stream"], true);
            assert!(body["messages"].as_array().unwrap().iter().any(|message| {
                message["content"].as_array().is_some_and(|parts| {
                    parts.iter().any(|part| {
                        part["file_id"]
                            .as_str()
                            .is_some_and(|id| id.starts_with("file-api-"))
                    })
                })
            }));
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: [DONE]\n\n",
                ))
                .unwrap()
        }
        async fn delete(
            axum::extract::State(counts): axum::extract::State<Counts>,
        ) -> axum::Json<serde_json::Value> {
            counts.deletes.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({"deleted":true}))
        }
        let oversized = FileInput {
            name: "big.png".into(),
            mime_type: "image/png".into(),
            bytes: std::sync::Arc::new(vec![0; INLINE_IMAGE_LIMIT + 1]),
            page_range: None,
        };
        assert!(oversized.bytes.len() > INLINE_IMAGE_LIMIT);
        let counts = Counts::default();
        let app = axum::Router::new()
            .route("/health", axum::routing::get(|| async { "ok" }))
            .route("/files", axum::routing::post(upload))
            .route("/files/{id}", axum::routing::delete(delete))
            .route("/chat/completions", axum::routing::post(chat))
            .with_state(counts.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let ready = crate::http_client::builder()
            .timeout(std::time::Duration::from_millis(200))
            .build()
            .unwrap();
        let ready_url = format!("http://{address}/health");
        loop {
            match ready.get(&ready_url).send().await {
                Ok(response) if response.status().is_success() => break,
                _ => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
            }
        }
        let client = DeepSeekClient::new(
            format!("http://{address}"),
            "deepseek-flash".into(),
            "key".into(),
        );
        let file_turn = |call_id: &str| {
            vec![ToolMessage::FileResult {
                call_id: call_id.into(),
                name: "upload_file".into(),
                content: "approved".into(),
                file: FileInput {
                    name: oversized.name.clone(),
                    mime_type: oversized.mime_type.clone(),
                    bytes: oversized.bytes.clone(),
                    page_range: None,
                },
            }]
        };
        let ok = client.chat_tools(file_turn("u1"), &[]).await.unwrap();
        assert!(matches!(ok.response, ToolChatResponse::Message(ref text) if text == "done"));
        assert_eq!(counts.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(counts.deletes.load(Ordering::SeqCst), 1);

        client.cleanup(&["file-api-1".into()]).await;
        assert_eq!(
            counts.deletes.load(Ordering::SeqCst),
            2,
            "cleanup deletes an uploaded Flash file id"
        );

        let pro_counts = Counts::default();
        let pro_app = axum::Router::new()
            .route("/files", axum::routing::post(upload))
            .route("/files/{id}", axum::routing::delete(delete))
            .route("/chat/completions", axum::routing::post(chat))
            .with_state(pro_counts.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, pro_app).await.unwrap() });
        let pro = DeepSeekClient::new(
            format!("http://{address}"),
            "deepseek-v4-pro".into(),
            "key".into(),
        );
        let refused = pro
            .chat_tools(
                vec![ToolMessage::FileResult {
                    call_id: "u3".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file: png(),
                }],
                &[],
            )
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("DeepSeek V4 Pro"));
        assert_eq!(pro_counts.uploads.load(Ordering::SeqCst), 0);
        assert_eq!(pro_counts.chats.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn ut_pap_604_helpers_are_unbound() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-604
        // COUNTEREXAMPLE: a helper clone inherits the main DeepSeek journal.
        let root = tempfile::tempdir().unwrap();
        let bound = client()
            .bind_conversation(
                crate::llm::ConversationScope {
                    profile_dir: root.path(),
                    document_id: "doc",
                },
                &[],
            )
            .await
            .unwrap()
            .unwrap();
        let helper = bound.client.unbound_helper_client().unwrap();
        assert_eq!(helper.name(), "deepseek/deepseek-flash");
        assert!(client().unbound_helper_client().is_some());
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_deepseek_mcp_catalogue_and_call_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: a complex sibling tool breaks this provider, or escaping
    // changes the original JSON string while parsing a returned MCP call.

    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    let client = DeepSeekClient::new(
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
async fn ut_pap_020_deepseek_tool_calls_finish_without_calls_is_protocol_error() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: DeepSeek stops with finish_reason=tool_calls and empty calls
    // and silently returns Message("") instead of Protocol.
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

    let app = axum::Router::new().route(
        "/chat/completions",
        axum::routing::post(|| async {
            let frames = [
                json!({"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"pondering"}}]}),
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            ];
            let mut sse = String::new();
            for f in frames {
                sse.push_str(&format!("data: {f}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = DeepSeekClient::new(
        format!("http://{addr}"),
        "deepseek-flash".into(),
        "key".into(),
    );
    let sink = |_: &str| {};
    let stream_err = client
        .chat_tools_stream(
            vec![ToolMessage::User("go".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .unwrap_err();
    srv.abort();
    assert!(
        matches!(stream_err, LlmError::Protocol(ref m) if m.contains("tool_calls") && m.contains("reasoning")),
        "got {stream_err}"
    );
}
