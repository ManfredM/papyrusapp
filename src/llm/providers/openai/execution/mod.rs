//! OpenAI-specific Responses execution adapter.
//!
//! OpenAI owns its wire schema, strict function definitions, file lifecycle,
//! phase policy, and opaque replay.

use futures::{stream, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use super::super::{
    ChatRequest, LlmClient, LlmError, ModelRequestTelemetry, OpenAiConversationLease, TokenStream,
    ToolCall, ToolChatResponse, ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};
use super::context::OpenAiTurnContext;
use super::OpenAiAuth;

pub(super) struct OpenAiResponsesClient {
    pub(super) scope: Option<crate::llm::ConversationKey>,
    pub(super) persistence:
        Option<std::sync::Arc<super::session::OpenAiConversationPersistenceGuard>>,
    base_url: String,
    model: String,
    auth: OpenAiAuth,
    web_search: bool,
    reasoning_effort: String,
    pub(super) include_compaction: bool,
    turn_context: OpenAiTurnContext,
    prefetched_intent: Mutex<Option<Value>>,
    conversation: Option<OpenAiConversationLease>,
    conversation_is_new: Mutex<bool>,
    acknowledged_messages: Mutex<usize>,
    http: reqwest::Client,
}

struct OpenAiAttemptError {
    error: LlmError,
    status: Option<reqwest::StatusCode>,
    conversation_exhausted: bool,
}

impl OpenAiAttemptError {
    fn is_stale_conversation(&self) -> bool {
        !self
            .error
            .to_string()
            .contains("misalignment_policy_violation")
            && self
                .status
                .is_some_and(|status| matches!(status.as_u16(), 400 | 403 | 404))
    }

    fn is_recoverable_conversation(&self) -> bool {
        self.conversation_exhausted || self.is_stale_conversation()
    }
}

#[cfg(test)]
mod tests;

impl OpenAiResponsesClient {
    #[cfg(test)]
    pub(super) fn new(
        base_url: String,
        model: String,
        api_key: String,
        web_search: bool,
        reasoning_effort: String,
    ) -> Self {
        Self::new_with_timeout(
            base_url,
            model,
            api_key,
            web_search,
            reasoning_effort,
            super::OPENAI_REQUEST_TIMEOUT,
        )
    }

    #[cfg(test)]
    pub(super) fn new_with_timeout(
        base_url: String,
        model: String,
        api_key: String,
        web_search: bool,
        reasoning_effort: String,
        timeout: std::time::Duration,
    ) -> Self {
        Self {
            scope: None,
            persistence: None,
            base_url,
            model,
            auth: OpenAiAuth::ApiKey(api_key),
            web_search,
            reasoning_effort,
            include_compaction: true,
            turn_context: OpenAiTurnContext::default(),
            prefetched_intent: Mutex::new(None),
            conversation: None,
            conversation_is_new: Mutex::new(false),
            acknowledged_messages: Mutex::new(0),
            http: super::openai_http_client(timeout),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_with_context(
        base_url: String,
        model: String,
        auth: OpenAiAuth,
        web_search: bool,
        reasoning_effort: String,
        turn_context: OpenAiTurnContext,
        prefetched_intent: Option<Value>,
        conversation: Option<OpenAiConversationLease>,
        conversation_is_new: bool,
    ) -> Self {
        let plan_usage = auth.is_plan_usage();
        Self {
            scope: None,
            persistence: None,
            base_url,
            model,
            auth,
            web_search,
            reasoning_effort,
            include_compaction: !plan_usage,
            turn_context,
            prefetched_intent: Mutex::new(prefetched_intent),
            conversation,
            conversation_is_new: Mutex::new(conversation_is_new),
            acknowledged_messages: Mutex::new(0),
            http: super::openai_http_client(super::OPENAI_REQUEST_TIMEOUT),
        }
    }

    fn tool_definitions(
        &self,
        tools: Option<&[ToolSpec]>,
        include_web_search: bool,
    ) -> Result<Vec<Value>, LlmError> {
        let mut definitions: Vec<Value> = tools
            .unwrap_or_default()
            .iter()
            .map(|tool| {
                Ok(json!({
                    "type": "function",
                    "name": tool.name,
                    "description": openai_tool_description(tool),
                    "strict": true,
                    "parameters": strict_parameters(&tool.name, &tool.parameters)?,
                }))
            })
            .collect::<Result<_, LlmError>>()?;
        if include_web_search {
            definitions.push(json!({ "type": "web_search" }));
        }
        Ok(definitions)
    }

    fn request_body_with_definitions(
        &self,
        input: Vec<Value>,
        definitions: Vec<Value>,
        stream: bool,
        tool_choice: Option<Value>,
        instructions: Option<String>,
        parallel_tool_calls: bool,
    ) -> Value {
        let mut body = json!({
            "model": self.model,
            "input": input,
            "tools": definitions,
            "reasoning": { "effort": self.reasoning_effort, "summary": "auto" },
            "parallel_tool_calls": parallel_tool_calls,
            "context_management": [{"type":"compaction", "compact_threshold":100000}],
        });
        // REQ-PAP-354 / DET-PAP-347: basic discovery does not authorize reasoning overrides;
        // fixed OpenAI discovery requests also omit context_management, whereas routed
        // OpenAI Auto/family successor models retain automatic compaction (REQ-PAP-247).
        if self.reasoning_effort == "provider-default" {
            body.as_object_mut()
                .expect("request object")
                .remove("reasoning");
        }
        if !self.include_compaction {
            body.as_object_mut()
                .expect("request object")
                .remove("context_management");
        }
        if let Some(conversation) = self.conversation.as_ref().filter(|lease| lease.is_active()) {
            body["conversation"] = json!(conversation.state().id);
        } else {
            body["store"] = json!(false);
        }
        if let Some(instructions) = instructions.filter(|value| !value.is_empty()) {
            body["instructions"] = json!(instructions);
        }
        if stream {
            body["stream"] = json!(true);
        }
        if let Some(tool_choice) = tool_choice {
            body["tool_choice"] = tool_choice;
        }
        if self.auth.is_plan_usage() {
            super::apply_plan_usage_body(&mut body);
        }
        body
    }

    fn request_body(
        &self,
        input: Vec<Value>,
        tools: Option<&[ToolSpec]>,
        stream: bool,
    ) -> Result<Value, LlmError> {
        let definitions = self.tool_definitions(tools, false)?;
        Ok(self.request_body_with_definitions(input, definitions, stream, None, None, false))
    }

    async fn complete_attempt(&self, body: Value) -> Result<Value, OpenAiAttemptError> {
        let plan_usage = self.auth.is_plan_usage();
        let token = self
            .auth
            .bearer_token()
            .await
            .map_err(|error| OpenAiAttemptError {
                error,
                status: None,
                conversation_exhausted: false,
            })?;
        let response = self
            .http
            .post(format!(
                "{}/v1/responses",
                self.base_url.trim_end_matches('/')
            ))
            .bearer_auth(token.as_str())
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                let message = format!("cannot reach OpenAI at {}: {error}", self.base_url);
                OpenAiAttemptError {
                    error: crate::llm::dispatched_http_send_error(error, message),
                    status: None,
                    conversation_exhausted: false,
                }
            })?;
        let status = response.status();
        if plan_usage && status.is_success() {
            return super::read_responses_sse_completed(response)
                .await
                .map_err(|error| OpenAiAttemptError {
                    error: error.with_stated_usage(None),
                    status: Some(status),
                    conversation_exhausted: false,
                });
        }
        let text = response.text().await.map_err(|error| OpenAiAttemptError {
            error: LlmError::transient(LlmError::Protocol(format!(
                "cannot read OpenAI response: {error}"
            )))
            .with_stated_usage(None),
            status: Some(status),
            conversation_exhausted: false,
        })?;
        if !status.is_success() {
            let provider_code = serde_json::from_str::<Value>(&text).ok().and_then(|value| {
                value
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
            let error = if provider_code.as_deref() == Some("misalignment_policy_violation") {
                safety_review_error()
            } else {
                LlmError::transient_if(
                    status,
                    LlmError::Unavailable(super::extract_openai_error_message(
                        status, &text, plan_usage,
                    )),
                )
                .with_stated_usage(None)
            };
            return Err(OpenAiAttemptError {
                error,
                status: Some(status),
                conversation_exhausted: false,
            });
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| OpenAiAttemptError {
            error: LlmError::Protocol(format!("invalid OpenAI response JSON: {error}"))
                .with_stated_usage(None),
            status: Some(status),
            conversation_exhausted: false,
        })?;
        Ok(value)
    }

    async fn complete(&self, body: Value) -> Result<Value, LlmError> {
        self.complete_attempt(body)
            .await
            .map_err(|failure| failure.error)
    }

    async fn complete_stream(
        &self,
        body: Value,
        streams: ToolStreamSinks<'_>,
    ) -> Result<Value, OpenAiAttemptError> {
        let plan_usage = self.auth.is_plan_usage();
        let token = self
            .auth
            .bearer_token()
            .await
            .map_err(|error| OpenAiAttemptError {
                error,
                status: None,
                conversation_exhausted: false,
            })?;
        let response = self
            .http
            .post(format!(
                "{}/v1/responses",
                self.base_url.trim_end_matches('/')
            ))
            .bearer_auth(token.as_str())
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                let message = format!("cannot reach OpenAI at {}: {error}", self.base_url);
                OpenAiAttemptError {
                    error: crate::llm::dispatched_http_send_error(error, message),
                    status: None,
                    conversation_exhausted: false,
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(OpenAiAttemptError {
                error: LlmError::transient_if(
                    status,
                    LlmError::Unavailable(super::extract_openai_error_message(
                        status, &text, plan_usage,
                    )),
                )
                .with_stated_usage(None),
                status: Some(status),
                conversation_exhausted: false,
            });
        }

        let mut completed = None;
        let mut terminal_error = None;
        let mut stated_usage = None;
        let mut output_deltas = String::new();
        let mut reasoning_deltas = String::new();
        let mut bytes = response.bytes_stream();
        let mut buffer = Vec::new();
        let digest = |line: &str,
                      completed: &mut Option<Value>,
                      terminal_error: &mut Option<(LlmError, bool)>,
                      stated_usage: &mut Option<crate::llm::TokenUsage>,
                      output_deltas: &mut String,
                      reasoning_deltas: &mut String|
         -> Result<(), LlmError> {
            let Some(data) = line.strip_prefix("data:") else {
                return Ok(());
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                return Ok(());
            }
            let payload: Value = serde_json::from_str(data)
                .map_err(|error| LlmError::Protocol(format!("invalid OpenAI SSE JSON: {error}")))?;
            let take_usage = |value: &Value, stated_usage: &mut Option<crate::llm::TokenUsage>| {
                if let Some(usage) = super::parse_openai_usage(value) {
                    *stated_usage = Some(usage);
                }
            };
            match payload["type"].as_str() {
                Some("response.output_text.delta") => {
                    if let Some(text) = payload["delta"].as_str() {
                        output_deltas.push_str(text);
                    }
                }
                Some("response.reasoning_summary_text.delta") => {
                    if let Some(text) = payload["delta"].as_str() {
                        reasoning_deltas.push_str(text);
                    }
                }
                Some("response.completed") => {
                    let response = payload["response"].clone();
                    ensure_completed_response(&response)?;
                    take_usage(&response, stated_usage);
                    *completed = Some(response);
                }
                Some("response.failed") | Some("response.incomplete") => {
                    let response = &payload["response"];
                    take_usage(response, stated_usage);
                    *terminal_error = Some((
                        response_terminal_error(response),
                        is_conversation_exhausted(response),
                    ));
                }
                Some("error") => {
                    if let Some(response) = payload.get("response") {
                        take_usage(response, stated_usage);
                    } else {
                        take_usage(&payload, stated_usage);
                    }
                    *terminal_error = Some((
                        stream_error(&payload),
                        is_stream_context_length_exceeded(&payload),
                    ));
                }
                _ => {}
            }
            Ok(())
        };

        while let Some(chunk) = bytes.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    return Err(OpenAiAttemptError {
                        error: LlmError::transient(LlmError::Protocol(format!(
                            "cannot read OpenAI stream: {error}"
                        )))
                        .with_stated_usage(stated_usage.clone()),
                        status: Some(status),
                        conversation_exhausted: false,
                    });
                }
            };
            buffer.extend_from_slice(&chunk);
            while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = buffer.drain(..=newline).collect();
                let line = std::str::from_utf8(&line)
                    .map_err(|error| OpenAiAttemptError {
                        error: LlmError::Protocol(format!(
                            "invalid UTF-8 in OpenAI stream: {error}"
                        ))
                        .with_stated_usage(stated_usage.clone()),
                        status: Some(status),
                        conversation_exhausted: false,
                    })?
                    .trim_end_matches(['\r', '\n'])
                    .to_string();
                digest(
                    &line,
                    &mut completed,
                    &mut terminal_error,
                    &mut stated_usage,
                    &mut output_deltas,
                    &mut reasoning_deltas,
                )
                .map_err(|error| OpenAiAttemptError {
                    error: error.with_stated_usage(stated_usage.clone()),
                    status: Some(status),
                    conversation_exhausted: false,
                })?;
            }
        }
        if !buffer.is_empty() {
            let line = std::str::from_utf8(&buffer)
                .map_err(|error| OpenAiAttemptError {
                    error: LlmError::Protocol(format!("invalid UTF-8 in OpenAI stream: {error}"))
                        .with_stated_usage(stated_usage.clone()),
                    status: Some(status),
                    conversation_exhausted: false,
                })?
                .trim()
                .to_string();
            digest(
                &line,
                &mut completed,
                &mut terminal_error,
                &mut stated_usage,
                &mut output_deltas,
                &mut reasoning_deltas,
            )
            .map_err(|error| OpenAiAttemptError {
                error: error.with_stated_usage(stated_usage.clone()),
                status: Some(status),
                conversation_exhausted: false,
            })?;
        }
        if let Some((error, conversation_exhausted)) = terminal_error {
            return Err(OpenAiAttemptError {
                error: error.with_stated_usage(stated_usage),
                status: Some(status),
                conversation_exhausted,
            });
        }
        let completed = completed.ok_or_else(|| OpenAiAttemptError {
            error: LlmError::Protocol("OpenAI stream ended without response.completed".into())
                .with_stated_usage(stated_usage),
            status: Some(status),
            conversation_exhausted: false,
        })?;
        (streams.reasoning_summary)(&reasoning_deltas);
        (streams.output)(&output_deltas);
        Ok(completed)
    }

    async fn tooled(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: Option<ToolStreamSinks<'_>>,
    ) -> Result<ToolChatStep, LlmError> {
        if messages.iter().all(|message| {
            !matches!(message, ToolMessage::AssistantToolCalls(calls) if calls.iter().any(|call| call.name == TASK_INTENT_TOOL))
        }) {
            if let Some(arguments) = self
                .prefetched_intent
                .lock()
                .expect("OpenAI prefetched intent lock poisoned")
                .take()
            {
                // REQ-PAP-247 / DET-PAP-231: Automatic already paid for and
                // validated this contract in the router response. Materialize
                // it as a normal local tool call so the provider-neutral loop
                // owns outline execution and phase state exactly as before.
                let nonce = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                return Ok(ToolChatStep::local(ToolChatResponse::Calls(vec![
                    ToolCall {
                        id: format!("papyrus-router-intent-{nonce}"),
                        name: TASK_INTENT_TOOL.into(),
                        arguments,
                        meta: Some(json!({"provider":"papyrus","local":true})),
                    },
                ])));
            }
        }
        // REQ-PAP-247 / DET-PAP-231: model-led ordinary conversation. Keep the
        // authorized catalogue accessible, including on the opening request.
        // Do not require a tool call because a semantic phase is incomplete,
        // and do not discard valid conversational text.
        let phase = phase_request(&messages, tools, self.web_search)?;
        let definitions = self.tool_definitions(Some(&phase.tools), phase.include_web_search)?;
        let parallel_tool_calls = phase.parallel_tool_calls;
        let tool_choice = phase.tool_choice;
        let phase_name = phase.name;
        let managed_authoring = tools.iter().any(|tool| tool.name == "get_outline")
            && tools.iter().any(|tool| tool.name == TASK_INTENT_TOOL);
        let original_messages = messages;
        let conversation_active = self
            .conversation
            .as_ref()
            .is_some_and(OpenAiConversationLease::is_active);
        let messages = if managed_authoring && !conversation_active {
            faithful_stateless_replay(original_messages.clone())
        } else {
            original_messages.clone()
        };
        let message_count = messages.len();
        let (input, uploaded, instructions) = self.prepare_turn_messages(messages).await?;
        let body = self.request_body_with_definitions(
            input,
            definitions.clone(),
            streams.is_some(),
            tool_choice.clone(),
            instructions,
            parallel_tool_calls,
        );
        let request_bytes = serde_json::to_vec(&body)
            .map_err(|error| {
                LlmError::Protocol(format!("cannot serialize OpenAI request: {error}"))
            })?
            .len() as u64;
        let started = std::time::Instant::now();
        let result = match streams {
            Some(streams) => self.complete_stream(body, streams).await,
            None => self.complete_attempt(body).await,
        }
        .and_then(|value| {
            if conversation_active && is_conversation_exhausted(&value) {
                Err(OpenAiAttemptError {
                    error: response_terminal_error(&value),
                    status: Some(reqwest::StatusCode::OK),
                    conversation_exhausted: true,
                })
            } else {
                Ok(value)
            }
        });
        let mut cleanup_error = None;
        for file_id in &uploaded {
            if let Err(error) = self.delete_file(file_id).await {
                cleanup_error = Some(error);
            }
        }
        let first_latency = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let mut telemetry = Vec::new();
        let value = match result {
            Ok(value) => value,
            Err(failure) if conversation_active && failure.is_recoverable_conversation() => {
                telemetry.push(ModelRequestTelemetry {
                    provider: "openai".into(),
                    phase: phase_name.to_string(),
                    request_bytes,
                    latency_ms: first_latency,
                    outcome: if failure.conversation_exhausted {
                        "conversation_exhausted".into()
                    } else {
                        "conversation_rejected".into()
                    },
                    usage: None,
                });
                self.conversation
                    .as_ref()
                    .expect("active OpenAI conversation lease")
                    .invalidate();
                super::record_lifecycle(
                    super::OpenAiLifecycleAction::Fallback,
                    super::OpenAiLifecycleOutcome::Rejected,
                    Some(super::OpenAiLifecycleStage::Response),
                    None,
                    Some(request_bytes),
                    Some(first_latency),
                );
                let retry_messages = if managed_authoring {
                    faithful_stateless_replay(original_messages)
                } else {
                    original_messages
                };
                let (retry_input, retry_uploaded, retry_instructions) =
                    self.prepare_turn_messages(retry_messages).await?;
                let retry_body = self.request_body_with_definitions(
                    retry_input,
                    definitions,
                    streams.is_some(),
                    tool_choice.clone(),
                    retry_instructions,
                    parallel_tool_calls,
                );
                let retry_bytes = serde_json::to_vec(&retry_body)
                    .map_err(|error| {
                        LlmError::Protocol(format!("cannot serialize OpenAI retry: {error}"))
                    })?
                    .len() as u64;
                let retry_started = std::time::Instant::now();
                let retry = match streams {
                    Some(streams) => self.complete_stream(retry_body, streams).await,
                    None => self.complete_attempt(retry_body).await,
                };
                let retry_latency =
                    retry_started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                let mut retry_cleanup_error = None;
                for file_id in &retry_uploaded {
                    if let Err(error) = self.delete_file(file_id).await {
                        retry_cleanup_error = Some(error);
                    }
                }
                let value = match retry {
                    Ok(value) => {
                        super::record_lifecycle(
                            super::OpenAiLifecycleAction::Fallback,
                            super::OpenAiLifecycleOutcome::Succeeded,
                            Some(super::OpenAiLifecycleStage::Response),
                            None,
                            Some(retry_bytes),
                            Some(retry_latency),
                        );
                        value
                    }
                    Err(failure) => {
                        super::record_lifecycle(
                            super::OpenAiLifecycleAction::Fallback,
                            super::OpenAiLifecycleOutcome::Failed,
                            Some(super::OpenAiLifecycleStage::Response),
                            None,
                            Some(retry_bytes),
                            Some(retry_latency),
                        );
                        return Err(failure.error);
                    }
                };
                if let Some(error) = retry_cleanup_error {
                    return Err(error);
                }
                let usage = super::parse_openai_usage(&value);
                telemetry.push(ModelRequestTelemetry {
                    provider: "openai".into(),
                    phase: phase_name.to_string(),
                    request_bytes: retry_bytes,
                    latency_ms: retry_latency,
                    outcome: "completed".into(),
                    usage,
                });
                value
            }
            Err(failure) => return Err(failure.error),
        };
        if let Some(error) = cleanup_error {
            return Err(error);
        }
        let usage = super::parse_openai_usage(&value);
        let response = match parse_response(&value, tools) {
            Ok(response) => response,
            Err(error) => return Err(error.with_stated_usage(usage)),
        };
        if let Err(error) =
            validate_required_tool_response(&response, &value, tool_choice.as_ref(), phase_name)
        {
            return Err(error.with_stated_usage(usage));
        }
        if self
            .conversation
            .as_ref()
            .is_some_and(OpenAiConversationLease::is_active)
        {
            *self
                .acknowledged_messages
                .lock()
                .expect("OpenAI message cursor lock poisoned") = message_count;
            *self
                .conversation_is_new
                .lock()
                .expect("OpenAI conversation state lock poisoned") = false;
        }
        if telemetry.is_empty() {
            telemetry.push(ModelRequestTelemetry {
                provider: "openai".into(),
                phase: phase_name.to_string(),
                request_bytes,
                latency_ms: first_latency,
                outcome: "completed".into(),
                usage: usage.clone(),
            });
        }
        Ok(ToolChatStep::new(response, usage).with_telemetry_attempts(telemetry))
    }

    async fn upload_file(&self, file: &super::super::FileInput) -> Result<String, LlmError> {
        let part = crate::llm::multipart_file(file)
            .mime_str(&file.mime_type)
            .map_err(|error| {
                LlmError::Protocol(format!("invalid OpenAI file MIME type: {error}"))
            })?;
        let form = reqwest::multipart::Form::new()
            .text("purpose", "user_data")
            .part("file", part);
        let token = self.auth.bearer_token().await?;
        let response = self
            .http
            .post(format!("{}/v1/files", self.base_url.trim_end_matches('/')))
            .bearer_auth(token.as_str())
            .multipart(form)
            .send()
            .await
            .map_err(|error| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot upload file to OpenAI: {error}"
                )))
            })?;
        let status = response.status();
        let body = response.text().await.map_err(|error| {
            LlmError::Protocol(format!("cannot read OpenAI file response: {error}"))
        })?;
        if !status.is_success() {
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!("OpenAI file upload returned {status}: {body}")),
            ));
        }
        serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|value| value["id"].as_str().map(str::to_string))
            .ok_or_else(|| LlmError::Protocol("OpenAI file upload returned no file id".into()))
    }

    async fn delete_file(&self, file_id: &str) -> Result<(), LlmError> {
        let token = self.auth.bearer_token().await?;
        let response = self
            .http
            .delete(format!(
                "{}/v1/files/{file_id}",
                self.base_url.trim_end_matches('/')
            ))
            .bearer_auth(token.as_str())
            .send()
            .await
            .map_err(|error| {
                LlmError::Unavailable(format!("cannot delete temporary OpenAI file: {error}"))
            })?;
        if !response.status().is_success() {
            return Err(LlmError::Unavailable(format!(
                "OpenAI temporary file cleanup returned {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn prepare_turn_messages(
        &self,
        mut messages: Vec<ToolMessage>,
    ) -> Result<(Vec<Value>, Vec<String>, Option<String>), LlmError> {
        if self
            .conversation
            .as_ref()
            .is_some_and(OpenAiConversationLease::is_active)
        {
            let cursor = *self
                .acknowledged_messages
                .lock()
                .expect("OpenAI message cursor lock poisoned");
            let is_new = *self
                .conversation_is_new
                .lock()
                .expect("OpenAI conversation state lock poisoned");
            let delta = messages.split_off(cursor.min(messages.len()));
            let mut instructions = Vec::new();
            let delta = delta
                .into_iter()
                .filter_map(|message| match message {
                    ToolMessage::System(value) => {
                        instructions.push(value);
                        None
                    }
                    ToolMessage::AssistantToolCalls(calls)
                        if calls.iter().all(|call| {
                            call.meta
                                .as_ref()
                                .is_some_and(|meta| meta["provider"] == "openai")
                        }) =>
                    {
                        None
                    }
                    other => Some(other),
                })
                .collect();
            let (mut input, uploaded) = self.prepare_messages(delta).await?;
            let mut orientation = if cursor > 0 {
                Vec::new()
            } else if is_new {
                self.turn_context.execution_items()
            } else {
                self.turn_context.execution_orientation_items()
            };
            orientation.append(&mut input);
            return Ok((
                orientation,
                uploaded,
                (!instructions.is_empty()).then(|| instructions.join("\n\n")),
            ));
        }
        let insertion = messages
            .iter()
            .position(|message| matches!(message, ToolMessage::User(_)))
            .unwrap_or(messages.len());
        let tail = messages.split_off(insertion);
        let (mut input, mut uploaded) = self.prepare_messages(messages).await?;
        input.extend(self.turn_context.execution_items());
        let (tail_input, tail_uploaded) = self.prepare_messages(tail).await?;
        input.extend(tail_input);
        uploaded.extend(tail_uploaded);
        Ok((input, uploaded, None))
    }

    async fn prepare_messages(
        &self,
        messages: Vec<ToolMessage>,
    ) -> Result<(Vec<Value>, Vec<String>), LlmError> {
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
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": content,
                    }));
                    let part = if matches!(file.mime_type.as_str(), "image/jpeg" | "image/png") {
                        let data =
                            base64::engine::general_purpose::STANDARD.encode(file.bytes.as_ref());
                        json!({
                            "type": "input_image",
                            "image_url": format!("data:{};base64,{data}", file.mime_type),
                        })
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
                    input.push(json!({
                        "role": "user",
                        "content": [
                            { "type": "input_text", "text": format!("Papyrus approved and attached '{}'.", file.name) },
                            part,
                        ],
                    }));
                }
                other => input.extend(map_messages(vec![other])),
            }
        }
        Ok((input, uploaded))
    }
}

/// REQ-PAP-247 / DET-PAP-231: a stateless Responses continuation must replay
/// every native output item exactly. Encrypted reasoning and future provider
/// item types are not reconstructible from canonical function calls.
fn faithful_stateless_replay(messages: Vec<ToolMessage>) -> Vec<ToolMessage> {
    messages
}

fn openai_tool_description(tool: &ToolSpec) -> String {
    let result = match tool.name.as_str() {
        "get_outline" => "UTF-8 outline lines containing element id, tag, depth, and preview text.",
        "read_element" => "UTF-8 serialized HTML for the requested element and its bounded content.",
        "read_chat_history" => "UTF-8 chat-history text with the requested bounded entries.",
        "list_directory" => "UTF-8 JSON directory listing containing entry name, kind, and file size/MIME type when known.",
        "file_read" => "UTF-8 file content for the requested path and range.",
        "line_count" => "UTF-8 JSON object with exact `path`, `line_count`, and `encoding` fields and no file content.",
        "search_files" => "UTF-8 match lines containing source path, position, and matching text.",
        "list_components" => "UTF-8 component-summary lines containing component name and purpose.",
        "read_component" => "UTF-8 component definition and usage guidance.",
        "inspect_style" => "UTF-8 JSON containing either a compact selected-style overview or one bounded exact CSS, example, or component source slice.",
        "use_skill" => "UTF-8 activated Skill instructions and the names of any readable bundled resources.",
        "read_skill_file" => "UTF-8 content of the requested activated-Skill resource.",
        "list_helper_jobs" => "UTF-8 JSON object with `jobs` entries (`job_id`, `helper`, `title`, `anchors`, `status`, `started_at`) and `composing`.",
        "read_report" => "UTF-8 report text, or one part of it behind a header naming its size, the part's byte range and the offset of the next part.",
        "plan_work" => "UTF-8 JSON object with `split`, `reason`, and either `independent_slices` or `mode` plus assigned `jobs`.",
        "plan_steps" => "UTF-8 plain-text acknowledgement naming how many steps the recorded or revised plan has.",
        "assign_helpers" => "UTF-8 JSON object with `jobs` entries containing `job_id`, `helper`, `anchors`, and `status`.",
        "submit_report" => {
            "UTF-8 JSON acknowledgement `{\"ok\":true}`."
        }
        "upload_file" => "UTF-8 attachment acknowledgement plus an application-supplied file input.",
        "view_image" | "inspect_viewport" => "UTF-8 capture metadata plus an application-supplied image input.",
        "scroll_document" => "UTF-8 ok: acknowledgement containing the resolved viewport position.",
        TASK_INTENT_TOOL => "UTF-8 ok: acknowledgement followed by the authoritative document outline.",
        "replace_element" | "edit_script" | "insert_before" | "insert_after"
        | "append_child" | "append_document" | "delete_element" | "insert_image"
        | "insert_image_from_url" | "generate_illustration" | "cut_and_paste" | "replace_document"
        | "apply_design" | "rename_document" | "set_document_state" => "UTF-8 ok: acknowledgement describing the applied document mutation.",
        "create_document" => "UTF-8 ok: acknowledgement describing the new document and starting prompt queued for turn completion.",
        "find_library_documents" => "UTF-8 JSON object with active-library folders (`folder_id`, `name`, `parent_id`, `path`), `current_document_id`, and `documents` (`document_id`, `title`, `folder_id`, `folder_path`, `archived`, `editable`, `read_only_reason`).",
        "attach_library_source" => "UTF-8 ok: acknowledgement listing existing library document/folder sources queued for attachment to this document at turn completion.",
        "open_document" => "UTF-8 ok: acknowledgement describing the target existing document, mode (open or background), optional prompt, and optional source attachments queued for turn completion.",
        _ => "plugin-defined UTF-8 text whose fields and payload meaning are defined by the plugin description above.",
    };
    format!(
        "{}\n\nResult contract: {result} Failure contract: UTF-8 text beginning with `error:` describes failure and must not be treated as successful evidence.",
        tool.description.trim()
    )
}

fn bounded_provider_text(value: &str) -> String {
    const LIMIT: usize = 512;
    let mut bounded = value.chars().take(LIMIT).collect::<String>();
    if value.chars().count() > LIMIT {
        bounded.push('…');
    }
    bounded
}

fn response_terminal_error(value: &Value) -> LlmError {
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("failed");
    let code = value
        .pointer("/error/code")
        .and_then(Value::as_str)
        .unwrap_or(status);
    let reason = value
        .pointer("/error/message")
        .or_else(|| value.pointer("/incomplete_details/reason"))
        .and_then(Value::as_str)
        .unwrap_or("OpenAI response did not complete");
    if code == "misalignment_policy_violation" {
        return safety_review_error();
    }
    let error = LlmError::Inference(format!(
        "OpenAI response {status} ({}) — {}",
        bounded_provider_text(code),
        bounded_provider_text(reason)
    ));
    // DET-PAP-403: a server error, rate limit, or non-policy incomplete stop
    // on OpenAI's side is recoverable in the dialog.
    let incomplete_retryable = status == "incomplete" && reason != "content_filter";
    if crate::llm::transient_error_kind(code) || incomplete_retryable {
        LlmError::transient(error)
    } else {
        error
    }
}

fn is_max_messages(value: &Value) -> bool {
    value.get("status").and_then(Value::as_str) == Some("incomplete")
        && value
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str)
            == Some("max_messages")
}

fn is_context_length_exceeded(value: &Value) -> bool {
    value.get("status").and_then(Value::as_str) == Some("failed")
        && value.pointer("/error/code").and_then(Value::as_str) == Some("context_length_exceeded")
}

fn is_stream_context_length_exceeded(value: &Value) -> bool {
    value.get("code").and_then(Value::as_str) == Some("context_length_exceeded")
        || value.pointer("/error/code").and_then(Value::as_str) == Some("context_length_exceeded")
}

fn is_conversation_exhausted(value: &Value) -> bool {
    is_max_messages(value) || is_context_length_exceeded(value)
}

fn stream_error(value: &Value) -> LlmError {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("stream_error");
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("OpenAI stream failed");
    if code == "misalignment_policy_violation" {
        return safety_review_error();
    }
    let error = LlmError::Inference(format!(
        "OpenAI stream error ({}) — {}",
        bounded_provider_text(code),
        bounded_provider_text(message)
    ));
    // DET-PAP-403: a server error or rate limit on OpenAI's side is temporary.
    if crate::llm::transient_error_kind(code) {
        LlmError::transient(error)
    } else {
        error
    }
}

fn safety_review_error() -> LlmError {
    LlmError::Inference(
        "OpenAI stopped this conversation for safety review (misalignment_policy_violation). Papyrus did not retry or continue with more actions. Any changes completed before the stop were not automatically undone.".into(),
    )
}

fn ensure_completed_response(value: &Value) -> Result<(), LlmError> {
    match value.get("status").and_then(Value::as_str) {
        None | Some("completed") => Ok(()),
        Some(_) => Err(response_terminal_error(value)),
    }
}

fn schema_has_type(schema: &Value, expected: &str) -> bool {
    match schema.get("type") {
        Some(Value::String(value)) => value == expected,
        Some(Value::Array(values)) => values.iter().any(|value| value.as_str() == Some(expected)),
        _ => false,
    }
}

fn one_of_has_disjoint_types(choices: &[Value]) -> bool {
    let mut seen = std::collections::HashSet::new();
    for choice in choices {
        let types = match choice.get("type") {
            Some(Value::String(value)) => vec![value.as_str()],
            Some(Value::Array(values)) => {
                let values = values.iter().filter_map(Value::as_str).collect::<Vec<_>>();
                if values.is_empty() {
                    return false;
                }
                values
            }
            _ => return false,
        };
        for value in types {
            // JSON Schema integers also satisfy the number type, so those two
            // names cannot prove mutually exclusive branches.
            let family = if matches!(value, "integer" | "number") {
                "number"
            } else {
                value
            };
            if !seen.insert(family.to_string()) {
                return false;
            }
        }
    }
    !seen.is_empty()
}

fn schema_error(tool: &str, path: &str, message: impl Into<String>) -> LlmError {
    LlmError::Protocol(format!(
        "invalid OpenAI strict tool schema in {tool} at {path}: {}",
        message.into()
    ))
}

pub(crate) fn is_configuration_schema_error(error: &LlmError) -> bool {
    error
        .to_string()
        .contains("invalid OpenAI strict tool schema")
}

fn make_nullable(schema: &mut Value, tool: &str, path: &str) -> Result<(), LlmError> {
    let Some(object) = schema.as_object_mut() else {
        return Err(schema_error(tool, path, "property schema is not an object"));
    };
    match object.get_mut("type") {
        Some(slot @ Value::String(_)) => {
            let original = slot.as_str().expect("string type").to_string();
            if original != "null" {
                *slot = json!([original, "null"]);
            }
        }
        Some(Value::Array(values)) => {
            if !values.iter().any(|value| value.as_str() == Some("null")) {
                values.push(json!("null"));
            }
        }
        _ => {
            if let Some(Value::Array(choices)) = object.get_mut("anyOf") {
                if !choices
                    .iter()
                    .any(|choice| choice.get("type").and_then(Value::as_str) == Some("null"))
                {
                    choices.push(json!({ "type": "null" }));
                }
            } else {
                return Err(schema_error(
                    tool,
                    path,
                    "optional property has neither a type nor an anyOf composition",
                ));
            }
        }
    }
    if let Some(values) = object.get_mut("enum") {
        let values = values
            .as_array_mut()
            .ok_or_else(|| schema_error(tool, path, "enum must be an array"))?;
        if !values.iter().any(Value::is_null) {
            values.push(Value::Null);
        }
    }
    Ok(())
}

fn schema_accepts_null(schema: &Value) -> bool {
    let typed = match schema.get("type") {
        Some(Value::String(kind)) => kind == "null",
        Some(Value::Array(kinds)) => kinds.iter().any(|kind| kind.as_str() == Some("null")),
        _ => false,
    };
    typed
        || schema
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| values.iter().any(Value::is_null))
        || schema
            .get("anyOf")
            .and_then(Value::as_array)
            .is_some_and(|choices| choices.iter().any(schema_accepts_null))
        || schema
            .get("oneOf")
            .and_then(Value::as_array)
            .is_some_and(|choices| choices.iter().any(schema_accepts_null))
}

fn originally_required(schema: &Value, name: &str) -> bool {
    schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| required.iter().any(|entry| entry.as_str() == Some(name)))
}

/// DET-PAP-173 / REQ-PAP-193: invert OpenAI strict optional-null encoding
/// back to the original local ToolSpec contract before shared validation.
fn restore_local_optional_semantics(schema: &Value, value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let properties = schema.get("properties").and_then(Value::as_object);
            let mut restored = serde_json::Map::new();
            for (name, child) in map {
                let declared = properties.and_then(|properties| properties.get(&name));
                let child_schema = declared.cloned().unwrap_or_else(|| json!({}));
                let child = restore_local_optional_semantics(&child_schema, child);
                if declared.is_some()
                    && child.is_null()
                    && !originally_required(schema, &name)
                    && !schema_accepts_null(&child_schema)
                {
                    continue;
                }
                restored.insert(name, child);
            }
            Value::Object(restored)
        }
        Value::Array(items) => {
            let item_schema = schema.get("items").cloned().unwrap_or_else(|| json!({}));
            Value::Array(
                items
                    .into_iter()
                    .map(|item| restore_local_optional_semantics(&item_schema, item))
                    .collect(),
            )
        }
        other => other,
    }
}

fn restore_tool_arguments(tools: &[ToolSpec], name: &str, arguments: Value) -> Value {
    match tools.iter().find(|spec| spec.name == name) {
        Some(spec) => restore_local_optional_semantics(&spec.parameters, arguments),
        None => arguments,
    }
}

/// REQ-PAP-193 / DET-PAP-173: OpenAI authoring is an application-controlled
/// sequence, not a prompt-only suggestion. The opening declaration returns the
/// authoritative outline in the same result, then the declared obligations
/// remain application-controlled until completion.
pub(crate) const TASK_INTENT_TOOL: &str = "declare_task_intent";
pub(crate) const AUTHORITATIVE_OUTLINE_MARKER: &str = "Authoritative current-document outline:";
pub(crate) const EMPTY_DOCUMENT_OUTLINE: &str = "(document is empty)";

pub(crate) fn task_intent_tool_spec() -> ToolSpec {
    ToolSpec {
        name: TASK_INTENT_TOOL.into(),
        description: format!("Begin this turn by declaring its operational contract. {} Papyrus validates the declaration and returns the authoritative current-document outline in this same tool result, eliminating a separate orientation request. After that result, authorized tools remain available; you may read and write as often as needed. Papyrus does not hide tools or refuse completion because of this declaration, progress, previous writes, or a guess that the work is done. relevant_tools names only optional built-in or connected tools genuinely needed for this request; core read/write/inspection tools stay available.", crate::llm::openai::prompt::OPENAI_AUTHORING_INTENT_RULE),
        parameters: json!({
            "type": "object",
            "properties": {
                "kind": {"type":"string", "enum":["answer", "mutation"]},
                "use_attached_sources": {"type":"boolean"},
                "use_web_search": {"type":"boolean"},
                "needs_layout_verification": {"type":"boolean"},
                "use_parallel_helpers": {"type":"boolean"},
                "relevant_tools": {
                    "type":"array",
                    "items":{"type":"string"},
                    "description":"Names of optional or connected tools needed in addition to Papyrus's authorized core tools"
                }
            },
            "required":["kind", "use_attached_sources", "use_web_search", "needs_layout_verification", "use_parallel_helpers", "relevant_tools"],
            "additionalProperties":false
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IntentKind {
    Answer,
    Mutation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TaskIntent {
    kind: IntentKind,
    use_attached_sources: bool,
    use_web_search: bool,
    needs_layout_verification: bool,
    use_parallel_helpers: bool,
    relevant_tools: Vec<String>,
}

impl TaskIntent {
    fn parse(arguments: &Value, offered: &HashSet<&str>) -> Result<Self, String> {
        let object = arguments
            .as_object()
            .ok_or_else(|| "task intent must be an object".to_string())?;
        let expected = HashSet::from([
            "kind",
            "use_attached_sources",
            "use_web_search",
            "needs_layout_verification",
            "use_parallel_helpers",
            "relevant_tools",
        ]);
        if object.keys().any(|key| !expected.contains(key.as_str())) {
            return Err("task intent contains an unknown field".into());
        }
        let kind = match object.get("kind").and_then(Value::as_str) {
            Some("answer") => IntentKind::Answer,
            Some("mutation") => IntentKind::Mutation,
            _ => return Err("task intent kind must be answer or mutation".into()),
        };
        let use_attached_sources = object
            .get("use_attached_sources")
            .and_then(Value::as_bool)
            .ok_or_else(|| "task intent use_attached_sources must be boolean".to_string())?;
        let use_web_search = object
            .get("use_web_search")
            .and_then(Value::as_bool)
            .ok_or_else(|| "task intent use_web_search must be boolean".to_string())?;
        let needs_layout_verification = object
            .get("needs_layout_verification")
            .and_then(Value::as_bool)
            .ok_or_else(|| "task intent needs_layout_verification must be boolean".to_string())?;
        if needs_layout_verification && kind != IntentKind::Mutation {
            return Err("layout verification requires mutation intent".into());
        }
        let use_parallel_helpers = object
            .get("use_parallel_helpers")
            .and_then(Value::as_bool)
            .ok_or_else(|| "task intent use_parallel_helpers must be boolean".to_string())?;
        if use_parallel_helpers
            && !(offered.contains("plan_work") && offered.contains("assign_helpers"))
        {
            return Err("parallel helpers require plan_work and assign_helpers".into());
        }
        let relevant = object
            .get("relevant_tools")
            .and_then(Value::as_array)
            .ok_or_else(|| "task intent relevant_tools must be an array".to_string())?;
        let mut seen = HashSet::new();
        let mut relevant_tools = Vec::with_capacity(relevant.len());
        for value in relevant {
            let name = value
                .as_str()
                .filter(|name| !name.is_empty())
                .ok_or_else(|| "task intent tool names must be non-empty strings".to_string())?;
            if !offered.contains(name) {
                return Err(format!("task intent names unavailable tool '{name}'"));
            }
            if is_phase_managed_tool(name) {
                return Err(format!("task intent cannot name managed tool '{name}'"));
            }
            if seen.insert(name) {
                relevant_tools.push(name.to_string());
            }
        }
        Ok(Self {
            kind,
            use_attached_sources,
            use_web_search,
            needs_layout_verification,
            use_parallel_helpers,
            relevant_tools,
        })
    }
}

pub(crate) fn validate_task_intent(
    arguments: &Value,
    tools: &[ToolSpec],
) -> Result<String, String> {
    let offered = tools.iter().map(|tool| tool.name.as_str()).collect();
    let intent = TaskIntent::parse(arguments, &offered)?;
    Ok(format!(
        "ok: task intent accepted (kind={}, attached={}, web={}, layout={}, helpers={}, relevant={})",
        match intent.kind {
            IntentKind::Answer => "answer",
            IntentKind::Mutation => "mutation",
        },
        intent.use_attached_sources,
        intent.use_web_search,
        intent.needs_layout_verification,
        intent.use_parallel_helpers,
        intent.relevant_tools.join(",")
    ))
}

fn is_success(content: &str) -> bool {
    !content.trim_start().starts_with("error:")
}

fn is_source_tool(name: &str, call: Option<&ToolCall>) -> bool {
    matches!(
        name,
        "list_directory" | "file_read" | "line_count" | "search_files" | "upload_file"
    ) || matches!(name, "get_outline" | "read_element")
        && call.is_some_and(|call| {
            call.arguments
                .get("source_id")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty())
        })
}

fn is_write_tool(name: &str) -> bool {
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
            | "attach_library_source"
            | "open_document"
            | "set_document_state"
    )
}

fn is_phase_managed_tool(name: &str) -> bool {
    matches!(
        name,
        TASK_INTENT_TOOL
            | "get_outline"
            | "read_element"
            | "list_components"
            | "read_component"
            | "inspect_style"
            | "list_directory"
            | "file_read"
            | "line_count"
            | "search_files"
            | "upload_file"
            | "plan_work"
            | "assign_helpers"
            | "list_helper_jobs"
            | "read_report"
            | "scroll_document"
            | "inspect_viewport"
    ) || is_write_tool(name)
}

pub(crate) fn task_intent_optional_tools(tools: &[ToolSpec]) -> Vec<ToolSpec> {
    tools
        .iter()
        .filter(|tool| !is_phase_managed_tool(&tool.name))
        .cloned()
        .collect()
}

#[derive(Debug, Default)]
struct OpenAiPhaseState {
    outline_complete: bool,
    document_empty: bool,
    intent: Option<TaskIntent>,
    helpers_complete: bool,
    research_delegated: bool,
    helpers_empty: bool,
    evidence_complete: bool,
    attached_source_complete: bool,
    web_source_complete: bool,
    write_complete: bool,
    layout_complete_after_write: bool,
}

impl OpenAiPhaseState {
    fn from_messages(messages: &[ToolMessage], tools: &[ToolSpec]) -> Self {
        let offered = tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<HashSet<_>>();
        let mut calls: HashMap<&str, (&ToolCall, usize)> = HashMap::new();
        let mut state = Self::default();
        let mut intent_at = None;
        let mut last_write_at = None;
        let mut last_inspect_at = None;
        for (index, message) in messages.iter().enumerate() {
            if let ToolMessage::AssistantToolCalls(batch) = message {
                if intent_at.is_some() && batch.iter().any(has_completed_web_search) {
                    state.web_source_complete = true;
                    state.evidence_complete = true;
                }
                for call in batch {
                    calls.insert(call.id.as_str(), (call, index));
                }
                continue;
            }
            let (call_id, name, content) = match message {
                ToolMessage::ToolResult {
                    call_id,
                    name,
                    content,
                }
                | ToolMessage::FileResult {
                    call_id,
                    name,
                    content,
                    ..
                } => (call_id.as_str(), name.as_str(), content.as_str()),
                _ => continue,
            };
            if !is_success(content) {
                continue;
            }
            let call = calls.get(call_id).map(|(call, _)| *call);
            if name == "get_outline"
                && !call.is_some_and(|call| {
                    call.arguments
                        .get("source_id")
                        .and_then(Value::as_str)
                        .is_some_and(|value| !value.is_empty())
                })
            {
                state.outline_complete = true;
            }
            if name == TASK_INTENT_TOOL {
                if content.contains(AUTHORITATIVE_OUTLINE_MARKER) {
                    state.outline_complete = true;
                    state.document_empty = content
                        .split_once(AUTHORITATIVE_OUTLINE_MARKER)
                        .is_some_and(|(_, outline)| outline.trim() == EMPTY_DOCUMENT_OUTLINE);
                }
                if state.outline_complete {
                    if let Some(call) = call {
                        if let Ok(intent) = TaskIntent::parse(&call.arguments, &offered) {
                            state.helpers_complete = false;
                            state.research_delegated = false;
                            state.helpers_empty = false;
                            state.evidence_complete = false;
                            state.attached_source_complete = false;
                            state.web_source_complete = false;
                            state.write_complete = false;
                            last_write_at = None;
                            last_inspect_at = None;
                            state.intent = Some(intent);
                            intent_at = Some(index);
                        }
                    }
                }
                continue;
            }
            if intent_at.is_none_or(|intent_index| index <= intent_index) {
                continue;
            }
            if is_source_tool(name, call) {
                state.attached_source_complete = true;
                state.evidence_complete = true;
            }
            if matches!(name, "assign_helpers" | "plan_work") {
                state.helpers_complete = true;
                if let Ok(result) = serde_json::from_str::<Value>(content) {
                    state.research_delegated |= result["settled"] != true
                        && (result["mode"] == "reports"
                            || (name == "assign_helpers"
                                && result["jobs"].as_array().is_some_and(|jobs| {
                                    !jobs.is_empty()
                                        && jobs.iter().all(|job| {
                                            job["anchors"].as_array().is_some_and(Vec::is_empty)
                                        })
                                })));
                    state.helpers_empty |=
                        result["settled"] == true && result["available_reports"] == 0;
                    if result["settled"] == true
                        && result["available_reports"].as_u64().unwrap_or(0) > 0
                    {
                        state.evidence_complete = true;
                        state.attached_source_complete = true;
                        state.web_source_complete = true;
                    }
                }
            }
            if name == "read_element"
                || state
                    .intent
                    .as_ref()
                    .is_some_and(|intent| intent.relevant_tools.iter().any(|tool| tool == name))
            {
                state.evidence_complete = true;
            }
            if is_write_tool(name) {
                state.write_complete = true;
                last_write_at = Some(index);
            }
            if name == "inspect_viewport" {
                last_inspect_at = Some(index);
            }
        }
        state.layout_complete_after_write = match (last_write_at, last_inspect_at) {
            (Some(write), Some(inspect)) => inspect > write,
            _ => false,
        };
        state
    }

    fn completion_ready(&self) -> bool {
        let Some(intent) = &self.intent else {
            return false;
        };
        // Report workers now own research; the separate compose turn is the
        // only writer. Do not demand a mutation from the spawning conductor.
        if self.research_delegated || self.helpers_empty {
            return true;
        }
        self.outline_complete
            && (!intent.use_parallel_helpers || self.helpers_complete)
            && (!intent.use_attached_sources || self.attached_source_complete)
            && (!intent.use_web_search || self.web_source_complete)
            && match intent.kind {
                IntentKind::Answer => {
                    intent.use_attached_sources
                        || intent.use_web_search
                        || self.evidence_complete
                        || self.document_empty
                }
                IntentKind::Mutation => {
                    self.write_complete
                        && (!intent.needs_layout_verification || self.layout_complete_after_write)
                }
            }
    }
}

fn has_completed_web_search(call: &ToolCall) -> bool {
    call.meta
        .as_ref()
        .and_then(|meta| meta.get("output"))
        .and_then(Value::as_array)
        .is_some_and(|output| {
            output.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("web_search_call")
                    && item.get("status").and_then(Value::as_str) == Some("completed")
            })
        })
}

struct PhaseRequest {
    tools: Vec<ToolSpec>,
    tool_choice: Option<Value>,
    name: &'static str,
    include_web_search: bool,
    parallel_tool_calls: bool,
}

fn independent_read_tools(tools: &[ToolSpec]) -> bool {
    !tools.is_empty()
        && tools.iter().all(|tool| {
            matches!(
                tool.name.as_str(),
                "get_outline"
                    | "read_element"
                    | "read_chat_history"
                    | "list_directory"
                    | "file_read"
                    | "line_count"
                    | "search_files"
                    | "list_components"
                    | "read_component"
                    | "inspect_style"
                    | "use_skill"
                    | "read_skill_file"
                    | "list_helper_jobs"
                    | "read_report"
                    | "upload_file"
                    | "view_image"
            )
        })
}

#[allow(dead_code)]
fn required_choice(tools: &[ToolSpec], include_web_search: bool) -> Option<Value> {
    match (tools, include_web_search) {
        ([], false) => None,
        ([], true) => Some(json!({"type":"web_search"})),
        ([tool], false) => Some(json!({"type":"function", "name":tool.name})),
        (tools, include_web_search) => {
            let mut allowed = tools
                .iter()
                .map(|tool| json!({"type":"function", "name":tool.name}))
                .collect::<Vec<_>>();
            if include_web_search {
                allowed.push(json!({"type":"web_search"}));
            }
            Some(json!({
                "type":"allowed_tools",
                "mode":"required",
                "tools":allowed
            }))
        }
    }
}

#[allow(dead_code)]
fn select_tools(tools: &[ToolSpec], names: &HashSet<&str>) -> Vec<ToolSpec> {
    tools
        .iter()
        .filter(|tool| names.contains(tool.name.as_str()))
        .cloned()
        .collect()
}

#[allow(dead_code)]
fn add_attached_source_tools(names: &mut HashSet<&str>) {
    names.extend([
        "list_directory",
        "file_read",
        "line_count",
        "search_files",
        "upload_file",
        "get_outline",
        "read_element",
    ]);
}

fn phase_request(
    messages: &[ToolMessage],
    tools: &[ToolSpec],
    web_search: bool,
) -> Result<PhaseRequest, LlmError> {
    let offered = tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect::<HashSet<_>>();
    if !offered.contains("get_outline") || !offered.contains(TASK_INTENT_TOOL) {
        return Ok(PhaseRequest {
            tools: tools.to_vec(),
            tool_choice: None,
            name: "unmanaged",
            include_web_search: web_search && offered.contains("submit_report"),
            parallel_tool_calls: false,
        });
    }
    let state = OpenAiPhaseState::from_messages(messages, tools);
    let mut require_web_search = false;
    let name = if let Some(intent) = state.intent.as_ref() {
        if state.completion_ready() {
            "complete"
        } else if (intent.use_parallel_helpers || intent.kind == IntentKind::Mutation)
            && offered.contains("plan_work")
            && !state.helpers_complete
        {
            "helpers"
        } else if intent.use_attached_sources && !state.attached_source_complete {
            "attached_source"
        } else if intent.use_web_search && !state.web_source_complete {
            if !web_search {
                return Err(LlmError::Protocol(
                    "OpenAI declared native web search when it is unavailable".into(),
                ));
            }
            require_web_search = true;
            if intent.kind == IntentKind::Answer {
                "web_answer"
            } else {
                "web_mutation"
            }
        } else if intent.kind == IntentKind::Answer && !state.evidence_complete {
            "evidence"
        } else if intent.kind == IntentKind::Mutation && !state.write_complete {
            "mutation"
        } else if intent.needs_layout_verification && !state.layout_complete_after_write {
            "layout"
        } else {
            "complete"
        }
    } else {
        "intent"
    };
    // Issue #814: every authorized tool stays discoverable and callable,
    // including the opening request. Ordinary conversation is model-led:
    // do not require a tool call because a semantic phase is incomplete.
    let selected = tools.to_vec();
    if selected.is_empty() && !require_web_search && !web_search {
        return Err(LlmError::Protocol(
            "OpenAI authoring phase has no applicable advertised tool".into(),
        ));
    }
    let include_web_search = web_search || require_web_search;
    let tool_choice = None;
    let parallel_tool_calls = !include_web_search && independent_read_tools(&selected);
    Ok(PhaseRequest {
        tools: selected,
        tool_choice,
        name,
        include_web_search,
        parallel_tool_calls,
    })
}

#[cfg(test)]
fn request_tool_choice(messages: &[ToolMessage], tools: &[ToolSpec]) -> Option<Value> {
    phase_request(messages, tools, false).ok()?.tool_choice
}

/// REQ-PAP-247 / DET-PAP-231: do not trust a remote endpoint to honor a
/// required tool choice.  The same policy sent on the wire is enforced again
/// on the parsed response before the provider-neutral loop can observe it.
fn validate_required_tool_response(
    response: &ToolChatResponse,
    raw: &Value,
    tool_choice: Option<&Value>,
    phase_name: &str,
) -> Result<(), LlmError> {
    let Some(choice) = tool_choice else {
        return Ok(());
    };
    if phase_name == "web_answer" {
        if !raw_has_completed_web_search(raw)
            || !matches!(response, ToolChatResponse::Message(message) if !message.trim().is_empty())
        {
            return Err(LlmError::Protocol(
                "OpenAI web answer lacked completed native search or final answer".into(),
            ));
        }
        return Ok(());
    }
    let ToolChatResponse::Calls(calls) = response else {
        return Err(LlmError::Protocol(
            "OpenAI returned prose while a tool phase was required".into(),
        ));
    };
    if calls.is_empty() {
        return Err(LlmError::Protocol(
            "OpenAI returned no calls while a tool phase was required".into(),
        ));
    }
    let allowed = match choice.get("type").and_then(Value::as_str) {
        Some("function") => choice
            .get("name")
            .and_then(Value::as_str)
            .into_iter()
            .collect::<std::collections::HashSet<_>>(),
        Some("allowed_tools") => choice
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect(),
        _ => return Ok(()),
    };
    if allowed.is_empty()
        || calls
            .iter()
            .any(|call| !allowed.contains(call.name.as_str()))
    {
        return Err(LlmError::Protocol(
            "OpenAI returned a function outside the required tool phase".into(),
        ));
    }
    if phase_name == "web_mutation"
        && !(raw_has_completed_web_search(raw) || calls.iter().any(has_completed_web_search))
    {
        return Err(LlmError::Protocol(
            "OpenAI returned a source-dependent write without completed native web search".into(),
        ));
    }
    Ok(())
}

fn raw_has_completed_web_search(value: &Value) -> bool {
    value["output"].as_array().is_some_and(|output| {
        output.iter().any(|item| {
            item["type"].as_str() == Some("web_search_call")
                && item["status"].as_str() == Some("completed")
        })
    })
}

fn normalize_strict_schema(schema: &mut Value, tool: &str, path: &str) -> Result<(), LlmError> {
    let Some(object) = schema.as_object_mut() else {
        return Err(schema_error(tool, path, "schema node is not an object"));
    };
    for keyword in [
        "allOf",
        "not",
        "dependentRequired",
        "dependentSchemas",
        "if",
        "then",
        "else",
        "patternProperties",
        "propertyNames",
        "unevaluatedProperties",
    ] {
        if object.contains_key(keyword) {
            return Err(schema_error(
                tool,
                path,
                format!("unsupported keyword '{keyword}'"),
            ));
        }
    }
    if let Some(one_of) = object.remove("oneOf") {
        if object.contains_key("anyOf") {
            return Err(schema_error(
                tool,
                path,
                "a schema node cannot contain both oneOf and anyOf",
            ));
        }
        let Some(choices) = one_of.as_array() else {
            return Err(schema_error(tool, path, "oneOf must be an array"));
        };
        if !one_of_has_disjoint_types(choices) {
            return Err(schema_error(
                tool,
                path,
                "oneOf branches are not provably disjoint by type",
            ));
        }
        object.insert("anyOf".into(), one_of);
    }

    if schema_has_type(schema, "object") {
        let originally_required = schema
            .get("required")
            .map(|required| {
                required
                    .as_array()
                    .ok_or_else(|| schema_error(tool, path, "required must be an array"))
            })
            .transpose()?
            .into_iter()
            .flatten()
            .map(|name| {
                name.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| schema_error(tool, path, "required entries must be strings"))
            })
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        if schema.get("properties").is_none() {
            schema["properties"] = json!({});
        }
        let names = schema
            .get("properties")
            .and_then(Value::as_object)
            .ok_or_else(|| schema_error(tool, path, "properties must be an object"))?
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
            for (name, property) in properties {
                let child = format!("{path}.properties.{name}");
                normalize_strict_schema(property, tool, &child)?;
                if !originally_required.contains(name) {
                    make_nullable(property, tool, &child)?;
                }
            }
        }
        schema["required"] = json!(names);
        schema["additionalProperties"] = json!(false);
    }
    if schema_has_type(schema, "array") {
        let items = schema
            .get_mut("items")
            .ok_or_else(|| schema_error(tool, path, "array schema has no items"))?;
        normalize_strict_schema(items, tool, &format!("{path}.items"))?;
    }
    if let Some(choices) = schema.get_mut("anyOf") {
        let choices = choices
            .as_array_mut()
            .ok_or_else(|| schema_error(tool, path, "anyOf must be an array"))?;
        if choices.is_empty() {
            return Err(schema_error(tool, path, "anyOf must not be empty"));
        }
        for (index, choice) in choices.iter_mut().enumerate() {
            normalize_strict_schema(choice, tool, &format!("{path}.anyOf.{index}"))?;
        }
    }
    if schema.get("$defs").is_some() {
        if !schema["$defs"].is_object() {
            return Err(schema_error(tool, path, "$defs must be an object"));
        }
        let keys = schema["$defs"]
            .as_object()
            .expect("$defs object")
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for key in keys {
            let child = format!("{path}.$defs.{key}");
            normalize_strict_schema(&mut schema["$defs"][key], tool, &child)?;
        }
    }
    Ok(())
}

fn strict_parameters(tool: &str, parameters: &Value) -> Result<Value, LlmError> {
    let mut parameters = parameters.clone();
    normalize_strict_schema(&mut parameters, tool, "$")?;
    Ok(parameters)
}

fn parse_response(value: &Value, tools: &[ToolSpec]) -> Result<ToolChatResponse, LlmError> {
    ensure_completed_response(value)?;
    let output = value
        .get("output")
        .and_then(Value::as_array)
        .ok_or_else(|| LlmError::Protocol("OpenAI response has no output array".into()))?;
    let mut calls = Vec::new();
    let mut text = String::new();
    for item in output {
        match item.get("type").and_then(Value::as_str) {
            Some("function_call") => {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| LlmError::Protocol("OpenAI function call has no name".into()))?;
                let call_id = item.get("call_id").and_then(Value::as_str).ok_or_else(|| {
                    LlmError::Protocol("OpenAI function call has no call_id".into())
                })?;
                let arguments = serde_json::from_str(
                    item.get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}"),
                )
                .map_err(|error| {
                    LlmError::Protocol(format!("invalid OpenAI function arguments: {error}"))
                })?;
                let arguments = restore_tool_arguments(tools, name, arguments);
                let meta = calls
                    .is_empty()
                    .then(|| json!({ "provider": "openai", "output": output }));
                calls.push(ToolCall {
                    id: call_id.to_string(),
                    name: name.to_string(),
                    arguments,
                    meta,
                });
            }
            Some("message") => {
                if let Some(parts) = item.get("content").and_then(Value::as_array) {
                    for part in parts {
                        if part.get("type").and_then(Value::as_str) == Some("output_text") {
                            if let Some(value) = part.get("text").and_then(Value::as_str) {
                                text.push_str(value);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if calls.is_empty() {
        Ok(ToolChatResponse::Message(text))
    } else {
        if !text.trim().is_empty() {
            let meta = calls[0]
                .meta
                .get_or_insert_with(|| json!({ "provider": "openai", "output": output }));
            if let Some(object) = meta.as_object_mut() {
                object.insert("assistant_text".into(), json!(text));
            }
        }
        Ok(ToolChatResponse::Calls(calls))
    }
}

fn map_messages(messages: Vec<ToolMessage>) -> Vec<Value> {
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
                    .filter(|meta| meta["provider"] == "openai")
                    .and_then(|meta| meta["output"].as_array())
                {
                    output.clone()
                } else {
                    calls
                        .into_iter()
                        .map(|call| {
                            json!({
                                "type": "function_call",
                                "call_id": call.id,
                                "name": call.name,
                                "arguments": call.arguments.to_string(),
                            })
                        })
                        .collect()
                }
            }
            ToolMessage::ToolResult {
                call_id, content, ..
            }
            | ToolMessage::FileResult {
                call_id, content, ..
            } => vec![json!({
                "type": "function_call_output",
                "call_id": call_id,
                "output": content,
            })],
        })
        .collect()
}

#[async_trait::async_trait]
impl LlmClient for OpenAiResponsesClient {
    fn unbound_helper_client(&self) -> Option<std::sync::Arc<dyn LlmClient>> {
        Some(std::sync::Arc::new(Self::new_with_context(
            self.base_url.clone(),
            self.model.clone(),
            self.auth.clone(),
            self.web_search,
            self.reasoning_effort.clone(),
            OpenAiTurnContext::default(),
            None,
            None,
            false,
        )))
    }

    fn authoring_system_prompt(&self) -> Option<String> {
        Some(crate::llm::openai::prompt::openai_tool_system_prompt())
    }

    async fn bind_conversation(
        &self,
        scope: crate::llm::ConversationScope<'_>,
        _history: &[ToolMessage],
    ) -> Result<Option<crate::llm::BoundConversation>, LlmError> {
        if self.scope.as_ref().is_some_and(|key| {
            key.profile_dir != scope.profile_dir || key.document_id != scope.document_id
        }) {
            return Err(LlmError::Protocol(
                "OpenAI execution cannot bind another conversation scope".into(),
            ));
        }
        let mut client = Self::new_with_context(
            self.base_url.clone(),
            self.model.clone(),
            self.auth.clone(),
            self.web_search,
            self.reasoning_effort.clone(),
            self.turn_context.clone(),
            self.prefetched_intent.lock().unwrap().clone(),
            self.conversation.clone(),
            *self.conversation_is_new.lock().unwrap(),
        );
        client.persistence = self.persistence.clone();
        client.scope = self.scope.clone();
        Ok(Some(crate::llm::BoundConversation {
            client: std::sync::Arc::new(client),
            context: crate::llm::ConversationContext {
                history: crate::llm::HistoryAvailability::Included,
                requires_document_revision: false,
            },
        }))
    }
    fn name(&self) -> String {
        format!("openai/{}", self.model)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn context_window(&self) -> Option<u64> {
        Some(1_050_000)
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let input = vec![
            json!({ "role": "system", "content": request.system }),
            json!({ "role": "user", "content": request.user }),
        ];
        let body = self.request_body(input, None, self.auth.is_plan_usage())?;
        let response = parse_response(&self.complete(body).await?, &[])?;
        let ToolChatResponse::Message(content) = response else {
            return Err(LlmError::Protocol(
                "OpenAI returned function calls on the plain-chat path".into(),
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
}
