//! xAI Grok provider using the Responses API, including server-side web search.

#[path = "xai/cleanup.rs"]
pub mod cleanup;
#[path = "xai/context.rs"]
pub mod context;
#[path = "xai/journal.rs"]
pub mod journal;
#[path = "xai/session.rs"]
mod session;
#[cfg(test)]
#[path = "xai/session_tests.rs"]
mod session_tests;
#[path = "xai/transport.rs"]
mod transport;

#[path = "xai/application.rs"]
pub(crate) mod application;

use futures::{stream, StreamExt};
use serde_json::json;

use super::{
    ChatRequest, LlmClient, LlmError, TokenStream, TokenUsage, ToolCall, ToolChatResponse,
    ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};
use std::sync::Arc;

pub struct XaiClient {
    base_url: String,
    model: String,
    api_key: String,
    web_search: bool,
    /// Within-turn provider-held conversation (DET-PAP-021 1e, DD-068 revised).
    chaining: bool,
    context_window: Option<u64>,
    /// Per-turn Grok reasoning effort (DET-PAP-033). yaml has no xAI dial.
    thinking_level: Option<String>,
    http: reqwest::Client,
    session: Option<Arc<session::Session>>,
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_xai_generation_deadline() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: this adapter bypasses the shared generation deadline.
    let client = XaiClient::new(String::new(), String::new(), String::new(), false);
    crate::llm::generation_deadline_tests::assert_two_hour_stream(client.http).await;
}

impl XaiClient {
    pub fn new(base_url: String, model: String, api_key: String, web_search: bool) -> Self {
        Self {
            base_url,
            model,
            api_key,
            web_search,
            chaining: false,
            context_window: None,
            thinking_level: None,
            http: super::generation_http_client(),
            session: None,
        }
    }

    pub fn with_chaining(mut self, chaining: bool) -> Self {
        self.chaining = chaining;
        self
    }

    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }

    pub fn with_thinking_level(mut self, level: Option<String>) -> Self {
        self.thinking_level = level;
        self
    }

    fn clone_client(&self) -> Self {
        Self {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: self.api_key.clone(),
            web_search: self.web_search,
            chaining: self.chaining,
            context_window: self.context_window,
            thinking_level: self.thinking_level.clone(),
            http: self.http.clone(),
            session: self.session.clone(),
        }
    }

    /// REQ-PAP-025 (issue #1361): this client without the provider's search.
    pub(crate) fn search_off(&self) -> Self {
        let mut next = self.clone_client();
        next.web_search = false;
        next
    }

    pub(crate) fn clone_with_thinking(&self, level: Option<String>) -> Self {
        let mut next = self.clone_client();
        next.thinking_level = level;
        next
    }

    fn request_body(
        &self,
        input: Vec<serde_json::Value>,
        tools: Option<&[ToolSpec]>,
        stream: bool,
    ) -> serde_json::Value {
        let mut definitions: Vec<serde_json::Value> = tools
            .unwrap_or_default()
            .iter()
            .map(|tool| {
                json!({
                    "type": "function",
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                })
            })
            .collect();
        if self.web_search {
            definitions.push(json!({ "type": "web_search" }));
        }
        // REQ-PAP-058 (issue #350): the Responses API retains conversations
        // for thirty days when `store` is absent (verified live 2026-07-30).
        // Papyrus keeps nothing at the provider until chaining opts in
        // deliberately, so every body — whole or streamed — says so.
        let mut body = json!({
            "model": self.model,
            "input": input,
            "tools": definitions,
            "store": false,
            // REQ-PAP-058 / DET-PAP-033: unbound stateless turns need the
            // same opaque reasoning continuity as the document journal.
            "include": ["reasoning.encrypted_content"],
        });
        if stream {
            body["stream"] = json!(true);
        }
        if let Some(level) = &self.thinking_level {
            body["reasoning_effort"] = json!(level);
        }
        body
    }

    async fn complete(&self, body: serde_json::Value) -> Result<serde_json::Value, LlmError> {
        let url = format!("{}/v1/responses", self.base_url.trim_end_matches('/'));
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach xAI at {}: {e}",
                    self.base_url
                )))
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|e| {
            LlmError::transient(LlmError::Protocol(format!("cannot read xAI response: {e}")))
        })?;
        if !status.is_success() {
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!("xAI returned {status}: {text}")),
            ));
        }
        serde_json::from_str(&text)
            .map_err(|e| LlmError::Protocol(format!("invalid xAI response JSON: {e}")))
    }

    /// DET-PAP-033 6 (DD-127): output and xAI's two documented summarized-
    /// reasoning delta names go to distinct sinks. The terminal completed
    /// response still feeds the unchanged parser (output grammar verified live
    /// 2026-07-30; summary grammar checked in xAI docs 2026-08-03).
    async fn complete_stream(
        &self,
        body: serde_json::Value,
        streams: ToolStreamSinks<'_>,
    ) -> Result<serde_json::Value, LlmError> {
        let url = format!("{}/v1/responses", self.base_url.trim_end_matches('/'));
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach xAI at {}: {e}",
                    self.base_url
                )))
            })?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!("xAI returned {status}: {text}")),
            ));
        }
        let mut completed: Option<serde_json::Value> = None;
        let mut bytes = response.bytes_stream();
        let mut buffer = Vec::new();
        let digest =
            |line: &str, completed: &mut Option<serde_json::Value>| -> Result<(), LlmError> {
                let Some(data) = line.strip_prefix("data:") else {
                    return Ok(());
                };
                let data = data.trim();
                if data.is_empty() || data == "[DONE]" {
                    return Ok(());
                }
                let payload: serde_json::Value = serde_json::from_str(data)
                    .map_err(|e| LlmError::Protocol(format!("invalid xAI SSE JSON: {e}")))?;
                match payload["type"].as_str() {
                    Some("response.output_text.delta") => {
                        if let Some(text) = payload["delta"].as_str() {
                            (streams.output)(text);
                        }
                    }
                    Some("response.reasoning_summary_text.delta")
                    | Some("response.reasoning_text.delta") => {
                        if let Some(text) = payload["delta"].as_str() {
                            (streams.reasoning_summary)(text);
                        }
                    }
                    Some("response.completed") => *completed = Some(payload["response"].clone()),
                    Some(event_type @ ("response.failed" | "response.incomplete" | "error")) => {
                        return Err(self.stream_terminal_error(event_type, &payload));
                    }
                    // reasoning summaries, item lifecycle, argument deltas: the
                    // completed response carries their outcome whole.
                    _ => {}
                }
                Ok(())
            };
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(|e| {
                LlmError::transient(LlmError::Protocol(format!("cannot read xAI stream: {e}")))
            })?;
            buffer.extend_from_slice(&chunk);
            while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = buffer.drain(..=newline).collect();
                let line = std::str::from_utf8(&line)
                    .map_err(|e| LlmError::Protocol(format!("invalid UTF-8 in xAI stream: {e}")))?
                    .trim_end_matches(['\r', '\n'])
                    .to_string();
                digest(&line, &mut completed)?;
            }
        }
        if !buffer.is_empty() {
            let line = std::str::from_utf8(&buffer)
                .map_err(|e| LlmError::Protocol(format!("invalid UTF-8 in xAI stream: {e}")))?
                .trim()
                .to_string();
            digest(&line, &mut completed)?;
        }
        completed
            .ok_or_else(|| LlmError::Protocol("xAI stream ended without response.completed".into()))
    }

    /// One tool step, whole or streamed: the upload lifecycle and parsing are
    /// identical either way, so both trait methods share this path.
    async fn tooled(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: Option<ToolStreamSinks<'_>>,
    ) -> Result<ToolChatStep, LlmError> {
        if let Some(session) = &self.session {
            return session.step(self, messages, tools, streams).await;
        }
        let (input, uploaded) = self.prepare_messages(messages).await?;
        let result = match streams {
            Some(streams) => {
                self.complete_stream(self.request_body(input, Some(tools), true), streams)
                    .await
            }
            None => {
                self.complete(self.request_body(input, Some(tools), false))
                    .await
            }
        };
        let mut cleanup_error = None;
        for file_id in &uploaded {
            if let Err(error) = self.delete_file(file_id).await {
                cleanup_error = Some(error);
            }
        }
        let value = result?;
        if let Some(error) = cleanup_error {
            return Err(error);
        }
        parse_stateless_response(&value)
            .map(|response| ToolChatStep::new(response, parse_usage(&value)))
    }

    // REQ-PAP-084: preserve the provider's reason, never retry unchanged size failures.
    pub(super) fn provider_refusal(
        &self,
        phase: &str,
        status: reqwest::StatusCode,
        value: &serde_json::Value,
    ) -> LlmError {
        // Issue #1234: xAI's 4xx bodies carry the reason as a plain `error`
        // string, e.g. {"code":"…","error":"…"}; read every shape it uses.
        let reason = value["error"]["message"]
            .as_str()
            .or_else(|| value["error"]["code"].as_str())
            .or_else(|| value["error"].as_str())
            .or_else(|| value["code"].as_str())
            .unwrap_or("request rejected by provider");
        let reason = self.sanitize_provider_text(reason);
        let message =
            format!("xAI {phase} returned {status}: {reason}; no automatic retry was made");
        if status.is_client_error() && status.as_u16() != 429 {
            LlmError::Inference(message)
        } else {
            // DET-PAP-403: 429 and server errors may succeed later.
            LlmError::transient_if(status, LlmError::Unavailable(message))
        }
    }

    fn sanitize_provider_text(&self, text: &str) -> String {
        let redacted = if self.api_key.is_empty() {
            text.to_owned()
        } else {
            text.replace(&self.api_key, "[redacted]")
        };
        redacted
            .chars()
            .filter(|c| !c.is_control())
            .take(512)
            .collect()
    }

    pub(super) fn stream_terminal_error(
        &self,
        event_type: &str,
        payload: &serde_json::Value,
    ) -> LlmError {
        if event_type == "response.incomplete" {
            let response = &payload["response"];
            let reason = response["incomplete_details"]["reason"]
                .as_str()
                .or_else(|| response["error"]["message"].as_str())
                .unwrap_or("incomplete response");
            let reason = self.sanitize_provider_text(reason);
            return LlmError::Protocol(format!("xAI generation incomplete: {reason}"));
        }
        let error_obj = if event_type == "response.failed" {
            &payload["response"]
        } else {
            payload
        };
        let code = error_obj["error"]["code"]
            .as_str()
            .or_else(|| error_obj["code"].as_str())
            .unwrap_or_default();
        let status = if crate::llm::transient_error_kind(code) {
            reqwest::StatusCode::SERVICE_UNAVAILABLE
        } else {
            reqwest::StatusCode::BAD_REQUEST
        };
        self.provider_refusal("generation", status, error_obj)
    }

    async fn upload_file(&self, file: &super::FileInput) -> Result<String, LlmError> {
        let part = crate::llm::multipart_file(file)
            .mime_str(&file.mime_type)
            .map_err(|error| LlmError::Protocol(format!("invalid xAI file MIME type: {error}")))?;
        let form = reqwest::multipart::Form::new()
            .text("purpose", "assistants")
            .part("file", part);
        let url = format!("{}/v1/files", self.base_url.trim_end_matches('/'));
        if let Some(session) = &self.session {
            session.begin_request(true)?;
        }
        let response = self
            .http
            .post(url)
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|error| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot upload file to xAI: {error}"
                )))
            })?;
        let status = response.status();
        let body = response.text().await.map_err(|error| {
            LlmError::Protocol(format!("cannot read xAI file response: {error}"))
        })?;
        if !status.is_success() {
            if let Some(session) = &self.session {
                if status.is_client_error() {
                    session.rejected_request()?;
                }
            }
            let value = serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default();
            return Err(self.provider_refusal(
                &format!("file upload '{}'", file.name),
                status,
                &value,
            ));
        }
        let id = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| value["id"].as_str().map(str::to_string))
            .ok_or_else(|| LlmError::Protocol("xAI file upload returned no file id".into()))?;
        if let Some(session) = &self.session {
            session.acknowledged(self, &id, true)?;
        }
        Ok(id)
    }

    async fn delete_file(&self, file_id: &str) -> Result<(), LlmError> {
        let url = format!("{}/v1/files/{file_id}", self.base_url.trim_end_matches('/'));
        let response = self
            .http
            .delete(url)
            .bearer_auth(&self.api_key)
            .send()
            .await
            .map_err(|error| {
                LlmError::Unavailable(format!("cannot delete temporary xAI file: {error}"))
            })?;
        if !response.status().is_success() {
            return Err(LlmError::Unavailable(format!(
                "xAI temporary file cleanup returned {}",
                response.status()
            )));
        }
        Ok(())
    }

    /// A chained step that never advanced the chain leaves nothing able to
    /// name its uploads — the chain's head is still the previous stored id —
    /// so they are deleted here rather than at turn end (DET-PAP-033 7a). The
    /// step's own error is what the caller sees; a cleanup fault does not
    /// replace it, because the upload is bounded by xAI's retention clock
    /// while the error is the thing the author needs told.
    async fn discard_uploads(&self, uploaded: &[String], error: LlmError) -> LlmError {
        for file_id in uploaded {
            if let Err(fault) = self.delete_file(file_id).await {
                if crate::debug_enabled() {
                    eprintln!("[papyrus-debug] xai discard_uploads: {file_id} failed: {fault}");
                }
            }
        }
        error
    }

    async fn prepare_messages(
        &self,
        messages: Vec<ToolMessage>,
    ) -> Result<(Vec<serde_json::Value>, Vec<String>), LlmError> {
        use base64::Engine;
        let mut input = Vec::new();
        let mut uploaded: Vec<String> = Vec::new();
        for message in messages {
            match message {
                ToolMessage::FileResult {
                    call_id,
                    content,
                    file,
                    ..
                } => {
                    input.push(json!({ "type": "function_call_output", "call_id": call_id, "output": content }));
                    let part = if matches!(file.mime_type.as_str(), "image/jpeg" | "image/png") {
                        let data =
                            base64::engine::general_purpose::STANDARD.encode(file.bytes.as_ref());
                        json!({ "type": "input_image", "image_url": format!("data:{};base64,{data}", file.mime_type) })
                    } else {
                        let file_id = match self.upload_file(&file).await {
                            Ok(value) => value,
                            Err(error) => {
                                for uploaded_id in &uploaded {
                                    let _ = self.delete_file(uploaded_id).await;
                                }
                                return Err(error);
                            }
                        };
                        uploaded.push(file_id.clone());
                        json!({ "type": "input_file", "file_id": file_id })
                    };
                    input.push(json!({ "role": "user", "content": [
                        { "type": "input_text", "text": format!("Papyrus approved and attached '{}'.", file.name) },
                        part
                    ] }));
                }
                other => input.extend(map_messages(vec![other])),
            }
        }
        Ok((input, uploaded))
    }
}

fn parse_response(value: &serde_json::Value) -> Result<ToolChatResponse, LlmError> {
    let output = value
        .get("output")
        .and_then(|v| v.as_array())
        .ok_or_else(|| LlmError::Protocol("xAI response has no output array".into()))?;
    let mut calls = Vec::new();
    let mut text = String::new();
    let mut item_types = Vec::new();
    for item in output {
        let item_type = item
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        item_types.push(item_type);
        match item_type {
            "function_call" => {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LlmError::Protocol("xAI function call has no name".into()))?;
                let call_id = item
                    .get("call_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LlmError::Protocol("xAI function call has no call_id".into()))?;
                let raw = item
                    .get("arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                let arguments = serde_json::from_str(raw).map_err(|e| {
                    LlmError::Protocol(format!("invalid xAI function arguments: {e}"))
                })?;
                calls.push(ToolCall {
                    id: call_id.to_owned(),
                    name: name.to_owned(),
                    arguments,
                    meta: None,
                });
            }
            "message" => {
                if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                    for part in parts {
                        if part.get("type").and_then(|v| v.as_str()) == Some("output_text") {
                            if let Some(value) = part.get("text").and_then(|v| v.as_str()) {
                                text.push_str(value);
                            }
                        }
                    }
                }
            }
            _ => {} // reasoning, search, citations, and future server-side metadata
        }
    }
    if let Some(status) = value
        .get("status")
        .and_then(|v| v.as_str())
        .filter(|status| *status != "completed")
    {
        let items = if item_types.is_empty() {
            "none".to_string()
        } else {
            item_types.join(", ")
        };
        if matches!(status, "failed" | "incomplete" | "cancelled") {
            let detail = value["error"]["message"]
                .as_str()
                .or_else(|| value["incomplete_details"]["reason"].as_str())
                .map(|reason| format!(" ({reason})"))
                .unwrap_or_default();
            return Err(LlmError::Protocol(format!(
                "xAI response did not complete (status: {status}; items: {items}){detail}"
            )));
        }
        if calls.is_empty() && text.is_empty() {
            return Err(LlmError::Protocol(format!(
                "xAI response has no usable output (status: {status}; items: {items})"
            )));
        }
    }
    if !calls.is_empty() {
        Ok(ToolChatResponse::Calls(calls))
    } else {
        Ok(ToolChatResponse::Message(text))
    }
}

/// The Responses API states usage beside the output array (DET-PAP-094; cache
/// reads verified 2026-07-30). The cache-read count has two documented homes —
/// a flat `cached_tokens` beside the other counts and the nested
/// `input_tokens_details.cached_tokens` — so the flat field is read first and
/// the nested one only when the flat one is not stated (DET-PAP-094 3a).
pub(crate) fn parse_usage(value: &serde_json::Value) -> Option<TokenUsage> {
    let usage = &value["usage"];
    TokenUsage::from_fields(
        usage,
        "input_tokens",
        "output_tokens",
        Some("total_tokens"),
        super::token_count(usage, "cached_tokens")
            .or_else(|| super::token_count(&usage["input_tokens_details"], "cached_tokens")),
    )
}

// REQ-PAP-058 / DET-PAP-033: bound sessions already own the native output
// in their private journal. Only unbound stateless turns need it on a call.
fn parse_stateless_response(value: &serde_json::Value) -> Result<ToolChatResponse, LlmError> {
    let mut response = parse_response(value)?;
    if let ToolChatResponse::Calls(calls) = &mut response {
        calls[0].meta = Some(json!({ "output": value["output"] }));
    }
    Ok(response)
}

fn map_messages(messages: Vec<ToolMessage>) -> Vec<serde_json::Value> {
    messages
        .into_iter()
        .flat_map(|message| match message {
            ToolMessage::System(content) => vec![json!({ "role": "system", "content": content })],
            ToolMessage::User(content) => vec![json!({ "role": "user", "content": content })],
            ToolMessage::Assistant(content) => {
                vec![json!({ "role": "assistant", "content": content })]
            }
            ToolMessage::AssistantToolCalls(calls) => {
                if let Some(output) = calls
                    .first()
                    .and_then(|call| call.meta.as_ref())
                    .and_then(|meta| meta["output"].as_array())
                {
                    output.clone()
                } else {
                    calls
                        .into_iter()
                        .map(|call| {
                            json!({
                                "type": "function_call", "call_id": call.id,
                                "name": call.name, "arguments": call.arguments.to_string(),
                            })
                        })
                        .collect()
                }
            }
            ToolMessage::ToolResult {
                call_id, content, ..
            } => vec![json!({
                "type": "function_call_output",
                "call_id": call_id,
                "output": content,
            })],
            ToolMessage::FileResult {
                call_id, content, ..
            } => vec![json!({
                "type": "function_call_output",
                "call_id": call_id,
                "output": content,
            })],
        })
        .collect()
}

impl XaiClient {
    // Provider-local journal primitive; callers outside the adapter bind by scope.
    fn bind_document_context(
        &self,
        path: &std::path::Path,
        history: &[ToolMessage],
    ) -> Result<Option<Arc<dyn LlmClient>>, LlmError> {
        let mut client = self.clone_client();
        client.session = Some(Arc::new(session::Session::bind(self, path, history)?));
        Ok(Some(Arc::new(client)))
    }
}

#[async_trait::async_trait]
impl LlmClient for XaiClient {
    fn unbound_helper_client(&self) -> Option<Arc<dyn LlmClient>> {
        let mut client = self.clone_client();
        client.session = None;
        Some(Arc::new(client))
    }

    async fn acquire_conversation_lease(
        &self,
        scope: super::ConversationScope<'_>,
    ) -> Option<Box<dyn super::ConversationLease>> {
        Some(Box::new(
            session::turn_lease(&session::document_path(scope)).await,
        ))
    }

    async fn bind_conversation(
        &self,
        scope: super::ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Option<super::BoundConversation>, LlmError> {
        let path = session::document_path(scope);
        let client = self
            .bind_document_context(&path, history)?
            .expect("xAI binding always returns a client");
        // Keep queued cleanup retry provider-owned. Pending cleanup is reported
        // by the bound client's existing status and still blocks key removal.
        let _ = client.resume_saved_context(&path).await;
        Ok(Some(super::BoundConversation {
            client,
            context: super::ConversationContext {
                history: super::HistoryAvailability::Included,
                requires_document_revision: true,
            },
        }))
    }

    fn finish_context_history(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        if let Some(session) = &self.session {
            session.finish_history(history)?;
        }
        Ok(())
    }

    fn context_maintenance_usage(&self) -> Vec<Option<TokenUsage>> {
        self.session
            .as_ref()
            .map(|session| session.maintenance_usage())
            .unwrap_or_default()
    }

    fn retains_document_context(&self) -> bool {
        self.session.is_some() && self.chaining
    }

    fn persistent_context_identity(&self) -> Option<(String, String)> {
        Some((
            self.base_url.trim_end_matches('/').to_string(),
            cleanup::account_fingerprint(&self.api_key),
        ))
    }

    async fn release_saved_context(&self, path: &std::path::Path) -> Result<(), LlmError> {
        cleanup::release(self, path).await
    }

    async fn resume_saved_context(&self, path: &std::path::Path) -> Result<(), LlmError> {
        cleanup::resume(self, path).await
    }

    async fn finish_document_context(&self) -> Result<(), LlmError> {
        if !self.chaining {
            if let Some(session) = &self.session {
                let state = session.journal.read()?.ok_or_else(cleanup::pending)?;
                if !state.files.is_empty() {
                    cleanup::release(self, &session.journal.path).await?;
                }
            }
        }
        Ok(())
    }

    fn context_cleanup_pending(&self) -> bool {
        self.session.as_ref().is_some_and(|session| {
            session
                .journal
                .read()
                .ok()
                .flatten()
                .is_none_or(|state| state.uncertain || state.in_flight || !state.cleanup.is_empty())
        })
    }

    fn name(&self) -> String {
        format!("xai/{}", self.model)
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

    fn without_web_search(&self) -> Option<Arc<dyn LlmClient>> {
        Some(Arc::new(self.search_off()))
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let input = vec![
            json!({ "role": "system", "content": request.system }),
            json!({ "role": "user", "content": request.user }),
        ];
        let response =
            parse_response(&self.complete(self.request_body(input, None, false)).await?)?;
        let ToolChatResponse::Message(content) = response else {
            return Err(LlmError::Protocol(
                "xAI returned function calls on the plain-chat path".into(),
            ));
        };
        Ok(Box::pin(stream::once(async move { Ok(content) })))
    }

    /// REQ-PAP-021 / DET-PAP-012 (issue #1619): a research job's step is
    /// streamed like a main step, so a long quiet one is not ended by a time
    /// limit before its first byte or a dropped idle connection.
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.tooled(messages, tools, Some(ToolStreamSinks::silent()))
            .await
    }

    #[cfg(test)]
    async fn chat_tools_whole(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.tooled(messages, tools, None).await
    }

    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        self.tooled(messages, tools, Some(streams)).await
    }

    /// DET-PAP-033 7 (DD-068 revised): one step against the turn's stored
    /// chain — `store: true`, only the uncovered suffix with assistant echoes
    /// skipped, `previous_response_id` once one exists, and the stored id
    /// recorded for the turn-end deletion.
    async fn chat_tools_chained(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        chain: &mut super::ChainState,
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        if !self.chaining {
            return self.chat_tools_stream(messages, tools, streams).await;
        }
        let covered = chain.covered();
        let suffix: Vec<ToolMessage> = messages[covered..]
            .iter()
            .filter(|message| !matches!(message, ToolMessage::AssistantToolCalls(_)))
            .cloned()
            .collect();
        let (input, uploaded) = self.prepare_messages(suffix).await?;
        let mut body = self.request_body(input, Some(tools), true);
        body["store"] = json!(true);
        if let Some(previous) = chain.previous() {
            body["previous_response_id"] = json!(previous);
        }
        // DET-PAP-033 7a: the stored conversation re-resolves every
        // `input_file` on each later request that names it, so the uploads
        // outlive this step and are deleted with the chain. Only a step that
        // advances the chain hands them over; one that does not leaves nothing
        // able to name them, and deletes them here.
        let value = match self.complete_stream(body, streams).await {
            Ok(value) => value,
            Err(error) => return Err(self.discard_uploads(&uploaded, error).await),
        };
        let Some(id) = value["id"].as_str().filter(|id| !id.is_empty()) else {
            let fact = LlmError::Protocol("xAI stored no response id for a chained turn".into());
            return Err(self.discard_uploads(&uploaded, fact).await);
        };
        chain.advance(id.to_string(), messages.len());
        chain.retain_files(uploaded);
        parse_response(&value).map(|response| ToolChatStep::new(response, parse_usage(&value)))
    }

    /// DD-068 revised: delete the turn's stored responses, best-effort.
    async fn delete_chain(&self, ids: &[String]) {
        for id in ids {
            let outcome = self
                .http
                .delete(format!(
                    "{}/v1/responses/{id}",
                    self.base_url.trim_end_matches('/')
                ))
                .bearer_auth(&self.api_key)
                .send()
                .await;
            if crate::debug_enabled() {
                match outcome {
                    Ok(response) => eprintln!(
                        "[papyrus-debug] xai delete_chain: {} -> {}",
                        id,
                        response.status()
                    ),
                    Err(error) => {
                        eprintln!("[papyrus-debug] xai delete_chain: {id} failed: {error}")
                    }
                }
            }
        }
    }

    /// DET-PAP-033 7a: delete the turn's uploaded files, best-effort, once the
    /// stored responses that referred to them are gone.
    async fn delete_files(&self, ids: &[String]) {
        for id in ids {
            let outcome = self.delete_file(id).await;
            if crate::debug_enabled() {
                match outcome {
                    Ok(()) => eprintln!("[papyrus-debug] xai delete_files: {id} -> deleted"),
                    Err(error) => {
                        eprintln!("[papyrus-debug] xai delete_files: {id} failed: {error}")
                    }
                }
            }
        }
    }

    fn supports_chaining(&self) -> bool {
        self.chaining && self.session.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_968_xai_marks_temporary_failures() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
        // COUNTEREXAMPLE: a busy xAI answer is not marked temporary, or
        // a refused request (400, 401) is.
        for (status, temporary) in crate::llm::UT_PAP_968_STATUSES {
            let base = crate::llm::status_endpoint(status).await;
            let client = XaiClient::new(base, "grok-test".into(), "key".into(), false);
            let error = client
                .chat_tools_whole(vec![ToolMessage::User("hello".into())], &[])
                .await
                .expect_err("scripted failure");
            assert_eq!(error.is_transient(), temporary, "{status}: {error}");
        }
    }
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn ut_pap_043_maps_responses_search_and_functions() {
        let client = XaiClient::new(
            "https://configured.invalid".into(),
            "configured-model".into(),
            "key".into(),
            true,
        );
        let tools = [ToolSpec {
            name: "replace_element".into(),
            description: "Replace".into(),
            parameters: json!({"type":"object"}),
        }];
        let input = map_messages(vec![
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "call_1".into(),
                name: "replace_element".into(),
                arguments: json!({"index":2}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "call_1".into(),
                name: "replace_element".into(),
                content: "ok".into(),
            },
        ]);
        let body = client.request_body(input, Some(&tools), false);
        assert!(
            body.get("stream").is_none(),
            "the whole-step body carries no stream flag"
        );
        // REQ-PAP-058 (issue #350): both paths refuse the provider's silent
        // thirty-day retention default.
        assert_eq!(body["store"], false, "the whole body keeps nothing at xAI");
        assert!(
            body.get("reasoning_effort").is_none(),
            "absent per-turn thinking omits Grok reasoning_effort"
        );
        let leveled = client.clone_with_thinking(Some("medium".into()));
        assert_eq!(
            leveled.request_body(Vec::new(), None, false)["reasoning_effort"],
            "medium"
        );
        assert!(
            client
                .request_body(Vec::new(), None, false)
                .get("reasoning_effort")
                .is_none(),
            "override must not mutate the registry client"
        );
        assert_eq!(
            client.request_body(Vec::new(), None, true)["store"],
            false,
            "and the streamed body likewise"
        );
        assert!(body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "web_search"));
        assert_eq!(body["tools"][0]["name"], "replace_element");
        assert_eq!(body["input"][0]["type"], "function_call");
        assert_eq!(body["input"][1]["type"], "function_call_output");
        assert_eq!(body["input"][1]["call_id"], "call_1");

        let value = json!({ "output": [{ "type": "function_call", "call_id": "call_1", "name": "replace_element", "arguments": "{\"index\":2}" }] });
        match parse_response(&value).unwrap() {
            ToolChatResponse::Calls(calls) => assert_eq!(calls[0].arguments["index"], 2),
            _ => panic!("expected function call"),
        }
        let text = json!({ "output": [{ "type":"message", "content":[{"type":"output_text", "text":"done"}] }] });
        assert!(
            matches!(parse_response(&text), Ok(ToolChatResponse::Message(ref s)) if s == "done")
        );
        assert!(matches!(
            parse_response(&json!({})),
            Err(LlmError::Protocol(_))
        ));
    }

    /// UT-PAP-043 step 5 (DET-PAP-033 6): streamed text reaches the sink while
    /// reasoning never does, and `response.completed` feeds the unchanged
    /// parser; a stream without it is an explicit protocol error.
    #[tokio::test]
    async fn ut_pap_043_streams_tool_steps_over_sse() {
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        #[derive(Clone, Default)]
        struct Mode {
            truncated: std::sync::Arc<AtomicBool>,
        }
        async fn respond(
            axum::extract::State(mode): axum::extract::State<Mode>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            assert_eq!(body["stream"], true);
            assert_eq!(body["store"], false, "stateless even when streaming");
            let mut sse = String::new();
            for frame in [
                json!({"type":"response.created"}),
                json!({"type":"response.reasoning_summary_text.delta","delta":"Checking "}),
                json!({"type":"response.reasoning_text.delta","delta":"the document."}),
                json!({"type":"response.reasoning.encrypted_content.delta","delta":"opaque"}),
                json!({"type":"response.output_text.delta","delta":"All "}),
                json!({"type":"response.output_text.delta","delta":"done."}),
            ] {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            if !mode.truncated.load(AtomicOrdering::SeqCst) {
                let completed = json!({"type":"response.completed","response":{
                    "output":[{"type":"message","content":[{"type":"output_text","text":"All done."}]}],
                    "usage":{"input_tokens":9,"output_tokens":2,"total_tokens":11,
                             "input_tokens_details":{"cached_tokens":4}},
                }});
                sse.push_str(&format!("data: {completed}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        let mode = Mode::default();
        let app = axum::Router::new()
            .route("/v1/responses", axum::routing::post(respond))
            .with_state(mode.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = XaiClient::new(
            format!("http://{address}"),
            "grok-4.6".into(),
            "key".into(),
            false,
        );
        let seen = std::sync::Mutex::new(Vec::<String>::new());
        let summaries = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |text: &str| seen.lock().unwrap().push(text.to_string());
        let summary_sink = |text: &str| summaries.lock().unwrap().push(text.to_string());
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks {
                    output: &sink,
                    reasoning_summary: &summary_sink,
                    ..ToolStreamSinks::silent()
                },
            )
            .await
            .expect("streamed step");
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            ["All ", "done."],
            "output text streams in order without summary contamination"
        );
        // CONFORMANCE: REQ-PAP-058 / UT-PAP-043
        // COUNTEREXAMPLE: either documented xAI summary variant is dropped or
        // is mixed into assistant output.
        assert_eq!(
            summaries.lock().unwrap().as_slice(),
            ["Checking ", "the document."],
        );
        assert!(
            matches!(step.response, ToolChatResponse::Message(ref text) if text == "All done.")
        );
        let usage = step.usage.expect("completed stated usage");
        assert_eq!(usage.total, Some(11));
        assert_eq!(
            usage.cached,
            Some(4),
            "the nested input_tokens_details home is read (live shape)"
        );

        // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
        // COUNTEREXAMPLE: a research job's step is sent without streaming.
        let research = client
            .chat_tools(vec![ToolMessage::User("research".into())], &[])
            .await
            .expect("streamed research step");
        assert!(
            matches!(research.response, ToolChatResponse::Message(ref text) if text == "All done.")
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            2,
            "a research step shows nothing"
        );

        // A stream that ends without response.completed is a protocol error.
        mode.truncated.store(true, AtomicOrdering::SeqCst);
        let error = client
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, LlmError::Protocol(ref m) if m.contains("response.completed")),
            "got {error}"
        );
    }

    /// UT-PAP-043 step 6 (DET-PAP-033 7): the chained wire shape — store,
    /// previous_response_id, suffix-only input — with deletion at close and,
    /// for the user-Stop shape, at drop.
    #[tokio::test]
    async fn ut_pap_043_chains_within_the_turn_and_deletes_at_drop() {
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        #[derive(Clone, Default)]
        struct Seen {
            bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
            deletes: std::sync::Arc<AtomicUsize>,
        }
        async fn respond(
            axum::extract::State(seen): axum::extract::State<Seen>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            let step = {
                let mut bodies = seen.bodies.lock().unwrap();
                bodies.push(body);
                bodies.len()
            };
            let response = if step == 1 {
                json!({"id":"resp-1","output":[{"type":"function_call","call_id":"c1","name":"get_outline","arguments":"{}"}],
                       "usage":{"input_tokens":9,"output_tokens":1,"total_tokens":10}})
            } else {
                json!({"id":"resp-2","output":[{"type":"message","content":[{"type":"output_text","text":"Done."}]}],
                       "usage":{"input_tokens":3,"output_tokens":1,"total_tokens":4}})
            };
            let completed = json!({"type":"response.completed","response":response});
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(format!(
                    "data: {completed}\n\ndata: [DONE]\n\n"
                )))
                .unwrap()
        }
        async fn delete(
            axum::extract::State(seen): axum::extract::State<Seen>,
        ) -> axum::Json<serde_json::Value> {
            seen.deletes.fetch_add(1, AtomicOrdering::SeqCst);
            axum::Json(json!({}))
        }
        let seen = Seen::default();
        let app = axum::Router::new()
            .route("/v1/responses", axum::routing::post(respond))
            .route("/v1/responses/{id}", axum::routing::delete(delete))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = std::sync::Arc::new(
            XaiClient::new(
                format!("http://{address}"),
                "grok-4.6".into(),
                "key".into(),
                false,
            )
            .with_chaining(true),
        );
        let mut chain = super::super::ChainState::new(client.clone());
        let sink = |_: &str| {};
        let mut messages = vec![ToolMessage::User("edit".into())];
        let step = client
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("opening chained step");
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("calls")
        };
        messages.push(ToolMessage::AssistantToolCalls(calls));
        messages.push(ToolMessage::ToolResult {
            call_id: "c1".into(),
            name: "get_outline".into(),
            content: "outline".into(),
        });
        client
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("chained continuation");

        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(bodies[0]["store"], true, "the opening call stores");
        assert!(bodies[0].get("previous_response_id").is_none());
        assert_eq!(bodies[1]["store"], true);
        assert_eq!(bodies[1]["previous_response_id"], "resp-1");
        let continuation = bodies[1]["input"].as_array().unwrap();
        assert_eq!(
            continuation.len(),
            1,
            "suffix only: the function_call_output, assistant echo skipped"
        );
        assert_eq!(continuation[0]["type"], "function_call_output");

        // The user-Stop shape: the state is dropped, never closed — the
        // deletion is spawned detached and still reaches the provider.
        drop(chain);
        for _ in 0..50 {
            if seen.deletes.load(AtomicOrdering::SeqCst) == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            seen.deletes.load(AtomicOrdering::SeqCst),
            2,
            "both stored ids deleted after the drop"
        );
    }

    /// UT-PAP-043 step 7 (DET-PAP-033 7a, DET-PAP-012 5a, issue #372): a
    /// chained step's uploaded file outlives the step that sent it, because the
    /// stored response keeps referring to it — deleting it per step is what
    /// made the next call die on `failed to resolve file_id via Files API`. It
    /// is deleted when the chain closes, after the responses that named it. The
    /// two paths that must not defer are pinned beside it: a failed chained
    /// step deletes immediately, and the stateless path is untouched.
    #[tokio::test]
    async fn ut_pap_043_chained_upload_outlives_its_step() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
        #[derive(Clone, Default)]
        struct Seen {
            log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
            bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
            uploads: std::sync::Arc<AtomicUsize>,
            responses: std::sync::Arc<AtomicUsize>,
            fail: std::sync::Arc<AtomicBool>,
        }
        impl Seen {
            fn note(&self, entry: &str) {
                self.log.lock().unwrap().push(entry.to_string());
            }
            fn entries(&self) -> Vec<String> {
                self.log.lock().unwrap().clone()
            }
            fn count(&self, entry: &str) -> usize {
                self.entries().iter().filter(|item| *item == entry).count()
            }
        }
        async fn upload(
            axum::extract::State(seen): axum::extract::State<Seen>,
        ) -> axum::Json<serde_json::Value> {
            let n = seen.uploads.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            seen.note("upload");
            axum::Json(json!({ "id": format!("file-{n}") }))
        }
        async fn respond(
            axum::extract::State(seen): axum::extract::State<Seen>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            seen.note("respond");
            seen.bodies.lock().unwrap().push(body.clone());
            if seen.fail.swap(false, AtomicOrdering::SeqCst) {
                // Exactly the shipped failure: the stored chain re-resolves an
                // `input_file` whose object is gone.
                return axum::response::Response::builder()
                    .status(400)
                    .body(axum::body::Body::from(
                        r#"{"code":"invalid-argument","error":"failed to resolve file_id via Files API"}"#,
                    ))
                    .unwrap();
            }
            let n = seen.responses.fetch_add(1, AtomicOrdering::SeqCst) + 1;
            let response = if n == 1 {
                json!({"id":"resp-1","output":[{"type":"function_call","call_id":"c1","name":"get_outline","arguments":"{}"}]})
            } else {
                json!({"id":format!("resp-{n}"),"output":[{"type":"message","content":[{"type":"output_text","text":"Done."}]}]})
            };
            let streamed = body["stream"] == json!(true);
            if !streamed {
                return axum::response::Response::builder()
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(response.to_string()))
                    .unwrap();
            }
            let completed = json!({"type":"response.completed","response":response});
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(format!(
                    "data: {completed}\n\ndata: [DONE]\n\n"
                )))
                .unwrap()
        }
        async fn delete_response(
            axum::extract::State(seen): axum::extract::State<Seen>,
        ) -> axum::Json<serde_json::Value> {
            seen.note("delete-response");
            axum::Json(json!({}))
        }
        async fn delete_file(
            axum::extract::State(seen): axum::extract::State<Seen>,
        ) -> axum::Json<serde_json::Value> {
            seen.note("delete-file");
            axum::Json(json!({ "deleted": true }))
        }
        let seen = Seen::default();
        let app = axum::Router::new()
            .route("/v1/files", axum::routing::post(upload))
            .route("/v1/files/{id}", axum::routing::delete(delete_file))
            .route("/v1/responses", axum::routing::post(respond))
            .route("/v1/responses/{id}", axum::routing::delete(delete_response))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let pdf = || ToolMessage::FileResult {
            call_id: "c-upload".into(),
            name: "upload_file".into(),
            content: "approved".into(),
            file: super::super::FileInput {
                name: "report.pdf".into(),
                mime_type: "application/pdf".into(),
                bytes: std::sync::Arc::new(b"%PDF-1.7 private".to_vec()),
                page_range: None,
            },
        };
        let chained = std::sync::Arc::new(
            XaiClient::new(
                format!("http://{address}"),
                "grok-4.6".into(),
                "key".into(),
                false,
            )
            .with_chaining(true),
        );
        let sink = |_: &str| {};

        let mut chain = super::super::ChainState::new(chained.clone());
        let mut messages = vec![ToolMessage::User("summarise it".into()), pdf()];
        let step = chained
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("the step that uploads");
        assert_eq!(seen.count("upload"), 1, "the file travels once");
        assert_eq!(
            seen.count("delete-file"),
            0,
            "the file the stored response still refers to is NOT deleted at the end of its step"
        );

        // The next step names previous_response_id, so xAI re-resolves the
        // stored input — which is only possible while the file still exists.
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("calls")
        };
        messages.push(ToolMessage::AssistantToolCalls(calls));
        messages.push(ToolMessage::ToolResult {
            call_id: "c1".into(),
            name: "get_outline".into(),
            content: "outline".into(),
        });
        chained
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("the continuation that re-resolves the stored file");
        assert_eq!(
            seen.bodies.lock().unwrap()[1]["previous_response_id"],
            "resp-1"
        );
        assert_eq!(seen.count("upload"), 1, "the bytes do not travel again");
        assert_eq!(seen.count("delete-file"), 0, "still alive mid-turn");

        chain.close().await;
        let entries = seen.entries();
        assert_eq!(
            entries.iter().filter(|e| *e == "delete-response").count(),
            2
        );
        assert_eq!(
            entries.iter().filter(|e| *e == "delete-file").count(),
            1,
            "the turn's one uploaded file is deleted when the turn ends"
        );
        let last_response_delete = entries
            .iter()
            .rposition(|e| e == "delete-response")
            .unwrap();
        let file_delete = entries.iter().position(|e| e == "delete-file").unwrap();
        assert!(
            file_delete > last_response_delete,
            "reference before referent: responses go first, then the file they named — got {entries:?}"
        );

        // A chained step that fails never advances the chain, so nothing
        // reachable can name its upload: it is deleted at the point of failure.
        let mut orphan = super::super::ChainState::new(chained.clone());
        seen.fail.store(true, AtomicOrdering::SeqCst);
        let before = seen.count("delete-file");
        let error = chained
            .chat_tools_chained(
                vec![ToolMessage::User("hi".into()), pdf()],
                &[],
                &mut orphan,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("the mock refuses this one");
        assert!(matches!(error, LlmError::Unavailable(_)), "got {error}");
        assert_eq!(
            seen.count("delete-file"),
            before + 1,
            "a failed chained step cleans up its own upload immediately"
        );
        drop(orphan);

        // The stateless path re-uploads the bytes every step, so its per-step
        // deletion is correct and must stay exactly where it is.
        let stateless = XaiClient::new(
            format!("http://{address}"),
            "grok-4.6".into(),
            "key".into(),
            false,
        );
        let before = seen.count("delete-file");
        stateless
            .chat_tools_whole(vec![ToolMessage::User("again".into()), pdf()], &[])
            .await
            .expect("stateless step");
        assert_eq!(
            seen.count("delete-file"),
            before + 1,
            "the stateless step still deletes its upload when it returns"
        );
    }

    /// UT-PAP-062: a private Grok document is uploaded, attached by file id,
    /// and deleted even though the provider conversation is otherwise stateless.
    #[tokio::test]
    async fn ut_pap_062_xai_temporary_file_transport_and_cleanup() {
        #[derive(Clone)]
        struct Counts {
            uploads: std::sync::Arc<AtomicUsize>,
            responses: std::sync::Arc<AtomicUsize>,
            deletes: std::sync::Arc<AtomicUsize>,
        }
        async fn upload(
            axum::extract::State(state): axum::extract::State<Counts>,
        ) -> axum::Json<serde_json::Value> {
            state.uploads.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({ "id": "file-test" }))
        }
        async fn respond(
            axum::extract::State(state): axum::extract::State<Counts>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::Json<serde_json::Value> {
            state.responses.fetch_add(1, Ordering::SeqCst);
            assert!(body["input"].as_array().unwrap().iter().any(|item| {
                item["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["file_id"] == "file-test"))
            }));
            axum::Json(
                json!({ "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "done" }] }] }),
            )
        }
        async fn delete(
            axum::extract::State(state): axum::extract::State<Counts>,
        ) -> axum::Json<serde_json::Value> {
            state.deletes.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({ "deleted": true }))
        }
        let counts = Counts {
            uploads: Default::default(),
            responses: Default::default(),
            deletes: Default::default(),
        };
        let app = axum::Router::new()
            .route("/v1/files", axum::routing::post(upload))
            .route("/v1/files/{id}", axum::routing::delete(delete))
            .route("/v1/responses", axum::routing::post(respond))
            .with_state(counts.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = XaiClient::new(
            format!("http://{address}"),
            "grok-4.6".into(),
            "key".into(),
            false,
        );
        let result = client
            .chat_tools_whole(
                vec![ToolMessage::FileResult {
                    call_id: "call-upload".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file: super::super::FileInput {
                        name: "notes.txt".into(),
                        mime_type: "text/plain".into(),
                        bytes: std::sync::Arc::new(b"private notes".to_vec()),
                        page_range: None,
                    },
                }],
                &[],
            )
            .await
            .unwrap();
        assert!(matches!(result.response, ToolChatResponse::Message(ref text) if text == "done"));
        assert_eq!(counts.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(counts.responses.load(Ordering::SeqCst), 1);
        assert_eq!(counts.deletes.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_xai_mcp_catalogue_and_call_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: a complex sibling tool breaks this provider, or escaping
    // changes the original JSON string while parsing a returned MCP call.

    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    let client = XaiClient::new(
        "https://unused.invalid".into(),
        "configured-model".into(),
        "never-sent".into(),
        false,
    );
    for count in [7, 128] {
        let specs = mcp_test_catalogue(count);
        for streaming in [false, true] {
            let body = client.request_body(Vec::new(), Some(&specs), streaming);
            assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
            for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
                assert_eq!(wire["name"], spec.name);
                assert_eq!(wire["description"], spec.description);
                assert_eq!(wire["parameters"], spec.parameters);
            }
        }
    }
    assert_mcp_test_call(parse_response(&json!({"output":[{"type":"function_call","call_id":"call_mcp","name":"mcp__fixture__tool_0","arguments":mcp_test_envelope().to_string()}]})).unwrap());
}

#[cfg(test)]
#[tokio::test]
async fn it_pap_248_grok_mcp_fragmented_http_stream_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / IT-PAP-248
    // COUNTEREXAMPLE: fragmented streamed bytes corrupt a nested argument
    // string or a large catalogue omits tools before Grok request dispatch.
    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    let specs = mcp_test_catalogue(128);
    let expected = specs.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router=axum::Router::new().route("/v1/responses",axum::routing::post(move |axum::Json(body):axum::Json<serde_json::Value>| {
        let expected=expected.clone();
        async move {
            assert_eq!(body["stream"],true);
            assert_eq!(body["tools"].as_array().unwrap().len(),128);
            for (wire,spec) in body["tools"].as_array().unwrap().iter().zip(&expected) {
                assert_eq!(wire["name"],spec.name);
                assert_eq!(wire["parameters"],spec.parameters);
                assert_eq!(wire["description"],spec.description);
            }
            let response=serde_json::json!({"output":[{"type":"function_call","call_id":"call_mcp","name":"mcp__fixture__tool_0","arguments":mcp_test_envelope().to_string()}]});
            let payload=format!("data: {}\n\n",serde_json::json!({"type":"response.completed","response":response}));
            let fragments=payload.as_bytes().chunks(3).map(|chunk|Ok::<_,std::io::Error>(chunk.to_vec())).collect::<Vec<_>>();
            axum::http::Response::builder().header("content-type","text/event-stream").body(axum::body::Body::from_stream(futures::stream::iter(fragments))).unwrap()
        }
    }));
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let client = XaiClient::new(
        format!("http://{address}"),
        "grok-4.6".into(),
        "never-sent-to-provider".into(),
        false,
    );
    let discard = |_part: &str| {};
    let step = client
        .chat_tools_stream(
            vec![ToolMessage::User("Read only".into())],
            &specs,
            ToolStreamSinks {
                output: &discard,
                reasoning_summary: &discard,
                ..ToolStreamSinks::silent()
            },
        )
        .await
        .unwrap();
    assert_mcp_test_call(step.response);
    server.abort();
}

#[cfg(test)]
#[test]
fn ut_pap_751_refusal_keeps_xai_string_reason() {
    // CONFORMANCE: REQ-PAP-058 / UT-PAP-751
    // COUNTEREXAMPLE: a real xAI 4xx whose reason is a plain `error` string
    // reaches the author as "request rejected by provider".
    let client = XaiClient::new(
        String::new(),
        "grok-4.7".to_owned(),
        "xai-secret".to_owned(),
        false,
    );
    let message = |status: u16, body: serde_json::Value| match client
        .provider_refusal(
            "generation",
            reqwest::StatusCode::from_u16(status).unwrap(),
            &body,
        )
        .inner()
        .clone()
    {
        LlmError::Inference(message) => ("inference", message),
        LlmError::Unavailable(message) => ("unavailable", message),
        other => panic!("unexpected refusal class: {other:?}"),
    };
    let expected = |status: &str, reason: &str| {
        format!("xAI generation returned {status}: {reason}; no automatic retry was made")
    };
    // The body shape xAI returned with HTTP 422 on 25 October 2026.
    assert_eq!(
        message(
            422,
            json!({"error": "Failed to deserialize the JSON body: `input` must be a string"})
        ),
        (
            "inference",
            expected(
                "422 Unprocessable Entity",
                "Failed to deserialize the JSON body: `input` must be a string"
            )
        )
    );
    assert_eq!(
        message(
            400,
            json!({"code": "Client specified an invalid argument", "error": "tool call id not found"})
        ),
        (
            "inference",
            expected("400 Bad Request", "tool call id not found")
        )
    );
    assert_eq!(
        message(400, json!({"error": {"message": "object reason"}})),
        ("inference", expected("400 Bad Request", "object reason"))
    );
    assert_eq!(
        message(400, json!({"error": {"code": "invalid_request"}})),
        ("inference", expected("400 Bad Request", "invalid_request"))
    );
    assert_eq!(
        message(400, json!({"code": "Client specified an invalid argument"})),
        (
            "inference",
            expected("400 Bad Request", "Client specified an invalid argument")
        )
    );
    assert_eq!(
        message(400, json!({})),
        (
            "inference",
            expected("400 Bad Request", "request rejected by provider")
        )
    );
    assert_eq!(
        message(429, json!({"error": "rate limited for key xai-secret"})),
        (
            "unavailable",
            expected("429 Too Many Requests", "rate limited for key [redacted]")
        )
    );
}

#[cfg(test)]
#[test]
fn ut_pap_043_unbound_stateless_replay_keeps_all_native_output() {
    // CONFORMANCE: REQ-PAP-058 / UT-PAP-043
    // COUNTEREXAMPLE: unbound Grok drops encrypted reasoning/search or repeats native calls on replay.
    let output = json!([
        {"type":"reasoning","id":"r1","encrypted_content":"opaque","summary":[],"future":{"flag":false}},
        {"type":"web_search_call","id":"s1","status":"completed","action":{"query":"distinctive-query"}},
        {"type":"message","id":"m1","role":"assistant","content":[{"type":"output_text","text":"Checking.","annotations":[]}]},
        {"type":"function_call","id":"f1","call_id":"c1","name":"get_outline","arguments":"{}","status":"completed"},
        {"type":"function_call","id":"f2","call_id":"c2","name":"read_element","arguments":"{\"id\":\"p7\"}","status":"completed"}
    ]);
    let ToolChatResponse::Calls(calls) =
        parse_stateless_response(&json!({"output":output})).unwrap()
    else {
        panic!("calls")
    };
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].id, "c1");
    assert_eq!(calls[0].name, "get_outline");
    assert_eq!(calls[0].arguments, json!({}));
    assert_eq!(calls[1].id, "c2");
    assert_eq!(calls[1].name, "read_element");
    assert_eq!(calls[1].arguments["id"], "p7");
    let replay = map_messages(vec![ToolMessage::AssistantToolCalls(calls)]);
    assert_eq!(replay.len(), 5, "all native output items exactly once");
    for (actual, expected) in replay.iter().zip(output.as_array().unwrap()) {
        for (field, value) in expected.as_object().unwrap() {
            assert_eq!(actual.get(field), Some(value), "native field {field}");
        }
    }
    assert_eq!(replay[0]["future"]["flag"], false);
    assert_eq!(replay[0]["summary"], json!([]));
    let client = XaiClient::new(
        "https://example.org".into(),
        "test".into(),
        "key".into(),
        true,
    );
    let body = client.request_body(replay, None, true);
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(body["store"], false);
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_xai_rejects_incomplete_failed_and_toolless_non_completed_responses() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: xAI silently turns a non-completed or reasoning-only
    // requires_action response into Message(""), or ignores response.incomplete.
    use axum::{routing::post, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // 1. parse_response rejects non-completed statuses without usable calls/output,
    //    and always rejects failed/incomplete/cancelled.
    let err_ra = parse_response(&json!({
        "status": "requires_action",
        "output": [{"type": "reasoning", "id": "r1", "summary": []}]
    }))
    .unwrap_err();
    assert!(
        matches!(err_ra, LlmError::Protocol(ref m) if m.contains("requires_action") && m.contains("reasoning")),
        "got {err_ra}"
    );
    let err_inc = parse_response(&json!({
        "status": "incomplete",
        "incomplete_details": {"reason": "max_output_tokens"},
        "output": [{"type": "message", "content": [{"type": "output_text", "text": "partial"}]}]
    }))
    .unwrap_err();
    assert!(
        matches!(err_inc, LlmError::Protocol(ref m) if m.contains("incomplete") && m.contains("max_output_tokens")),
        "got {err_inc}"
    );

    // 2. complete_stream handles response.incomplete and response.failed explicitly.
    let mode = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/responses",
        post({
            let mode = Arc::clone(&mode);
            move |Json(_): Json<serde_json::Value>| async move {
                let frame = match mode.fetch_add(1, Ordering::SeqCst) {
                    0 => json!({
                        "type": "response.incomplete",
                        "response": {
                            "status": "incomplete",
                            "incomplete_details": {"reason": "max_output_tokens"}
                        }
                    }),
                    _ => json!({
                        "type": "response.failed",
                        "response": {
                            "status": "failed",
                            "error": {"code": "server_error", "message": "upstream failure"}
                        }
                    }),
                };
                let sse = format!("data: {frame}\n\ndata: [DONE]\n\n");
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
    let client = XaiClient::new(
        format!("http://{addr}"),
        "grok-4.6".into(),
        "key".into(),
        false,
    );
    let sink = |_: &str| {};
    let err_stream_inc = client
        .chat_tools_stream(
            vec![ToolMessage::User("hi".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .unwrap_err();
    assert!(
        err_stream_inc.to_string().contains("incomplete")
            && err_stream_inc.to_string().contains("max_output_tokens"),
        "expected incomplete reason, got {err_stream_inc}"
    );
    let err_stream_fail = client
        .chat_tools_stream(
            vec![ToolMessage::User("hi".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .unwrap_err();
    srv.abort();
    assert!(
        err_stream_fail.is_transient(),
        "server_error should be transient: {err_stream_fail}"
    );
    assert!(
        err_stream_fail.to_string().contains("upstream failure"),
        "expected failed message, got {err_stream_fail}"
    );
}
