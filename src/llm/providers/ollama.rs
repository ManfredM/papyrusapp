//! Ollama provider (DET-PAP-013): `LlmClient` against a local Ollama server.
//! Default endpoint http://127.0.0.1:11434 — loopback, per REQ-PAP-NF-003.

use futures::StreamExt;
use serde_json::json;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use super::{
    ChatRequest, LlmClient, LlmError, TokenStream, TokenUsage, ToolCall, ToolChatResponse,
    ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};

/// Context window requested from Ollama when none is configured. Ollama's own
/// default (~4k tokens) silently truncates the front of long prompts, cutting
/// the tool schemas first.
const NUM_CTX: u64 = 16384;

#[path = "ollama_files.rs"]
mod files;
pub(crate) use files::supports_file_type;

pub struct OllamaClient {
    base_url: String,
    model: String,
    /// Bearer key for Ollama Cloud (REQ-PAP-039); `None` for local Ollama.
    api_key: Option<String>,
    /// Declared capacity (REQ-PAP-123). Papyrus pins Ollama's window itself, so
    /// this is the value *sent* as `options.num_ctx`, not merely a report.
    context_window: Option<u64>,
    /// Discovered active context window from local `/api/show` (`0` = unknown / fallback).
    live_context: Arc<AtomicU64>,
    /// Guards one-shot probing once `/api/show` returns HTTP 2xx; transient startup
    /// failures leave this false so a later call after `ollama serve` starts can discover.
    show_probed: Arc<tokio::sync::Mutex<bool>>,
    http: reqwest::Client,
    file_types: Vec<String>,
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_ollama_generation_deadline() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: this adapter bypasses the shared generation deadline.
    let client = OllamaClient::new(String::new(), String::new());
    crate::llm::generation_deadline_tests::assert_two_hour_stream(client.http).await;
}

/// Extract an Ollama model's configured or architectural context length from
/// `POST /api/show`: explicit Modelfile `parameters` `num_ctx` first, then the
/// largest positive `model_info["*.context_length"]` entry.
fn parse_show_context_length(value: &serde_json::Value) -> Option<u64> {
    if let Some(params) = value.get("parameters").and_then(|v| v.as_str()) {
        for line in params.lines() {
            let mut parts = line.split_whitespace();
            if parts.next() == Some("num_ctx") {
                if let Some(n) = parts.next().and_then(|s| s.parse::<u64>().ok()) {
                    if n > 0 {
                        return Some(n);
                    }
                }
            }
        }
    }
    value
        .get("model_info")
        .and_then(|v| v.as_object())
        .and_then(|map| {
            map.iter()
                .filter(|(k, _)| *k == "context_length" || k.ends_with(".context_length"))
                .filter_map(|(_, v)| v.as_u64())
                .filter(|&n| n > 0)
                .max()
        })
}

impl OllamaClient {
    /// Local Ollama: `base_url`/`model` from the resolved `Config`
    /// (DET-PAP-021). No key, no environment reads.
    pub fn new(base_url: String, model: String) -> Self {
        OllamaClient {
            base_url,
            model,
            api_key: None,
            context_window: None,
            live_context: Arc::new(AtomicU64::new(0)),
            show_probed: Arc::new(tokio::sync::Mutex::new(false)),
            http: super::generation_http_client(),
            file_types: vec!["text/plain".into()],
        }
    }

    /// Ollama Cloud (REQ-PAP-039): same `/api/chat` protocol over
    /// `https://ollama.com`, authenticated with a Bearer key.
    pub fn with_api_key(base_url: String, model: String, api_key: String) -> Self {
        OllamaClient {
            base_url,
            model,
            api_key: Some(api_key),
            context_window: None,
            live_context: Arc::new(AtomicU64::new(0)),
            show_probed: Arc::new(tokio::sync::Mutex::new(false)),
            http: super::generation_http_client(),
            file_types: vec!["text/plain".into()],
        }
    }

    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }

    pub fn with_file_capability(
        mut self,
        capability: Option<&crate::config::FileUploadCapability>,
    ) -> Self {
        self.file_types = capability
            .map(|c| c.mime_types.clone())
            .unwrap_or_else(|| vec!["text/plain".into()]);
        self
    }

    /// The window this client requests — and therefore the only capacity it can
    /// honestly report. One value, used by both request bodies and by
    /// `context_window()`, so the report and the request cannot drift apart.
    ///
    /// Issue #926: Ollama Cloud's hosted models are far larger than the local
    /// default this pin exists for, so the cloud path asks for no window of
    /// its own unless one is configured, and reports none.
    fn requested_context(&self) -> Option<u64> {
        match (self.context_window, self.api_key.is_some()) {
            (Some(window), _) => Some(window),
            (None, true) => None,
            (None, false) => {
                let live = self.live_context.load(Ordering::Relaxed);
                Some(if live > 0 { live } else { NUM_CTX })
            }
        }
    }

    /// Query local Ollama's `POST /api/show` once to discover the model's live
    /// context length (Modelfile `parameters` `num_ctx` first, then maximum
    /// positive `model_info["*.context_length"]`), falling back cleanly to `NUM_CTX`.
    async fn ensure_context_discovered(&self) {
        if self.context_window.is_some()
            || self.api_key.is_some()
            || self.live_context.load(Ordering::Relaxed) > 0
            || self.base_url.trim().is_empty()
        {
            return;
        }
        let mut probed = self.show_probed.lock().await;
        if *probed {
            return;
        }
        let url = format!("{}/api/show", self.base_url.trim_end_matches('/'));
        let Ok(resp) = self
            .post(&url)
            .timeout(std::time::Duration::from_secs(2))
            .json(&json!({ "model": self.model }))
            .send()
            .await
        else {
            return;
        };
        if !resp.status().is_success() {
            return;
        }
        *probed = true;
        if let Ok(value) = resp.json::<serde_json::Value>().await {
            if let Some(ctx) = parse_show_context_length(&value) {
                self.live_context.store(ctx, Ordering::Relaxed);
            }
        }
    }

    /// `options` for a request body: the window, when one is requested.
    fn options(&self) -> serde_json::Value {
        match self.requested_context() {
            Some(window) => json!({ "num_ctx": window }),
            None => json!({}),
        }
    }

    /// The hint that follows a failure: local Ollama can be started or a
    /// model pulled; for Ollama Cloud neither applies (issue #926).
    fn hint(&self, local: String) -> String {
        if self.api_key.is_some() {
            String::new()
        } else {
            local
        }
    }

    /// The `/api/chat` body for one tool-calling step. Built here rather than
    /// inline so a test can assert that the window reported by
    /// `context_window()` is the same one this body requests (UT-PAP-108).
    pub(crate) fn tool_body(
        &self,
        messages: &[ToolMessage],
        tools: &[ToolSpec],
    ) -> Result<serde_json::Value, LlmError> {
        let msgs = files::messages(messages, &self.file_types)?;
        let tool_defs: Vec<serde_json::Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        Ok(json!({
            "model": self.model,
            "stream": false,
            "messages": msgs,
            "tools": tool_defs,
            // Ollama's default context (~4k tokens) silently truncates the
            // front of long prompts — cutting the tool schemas first, which
            // breaks tool calling entirely. Request a larger window.
            "options": self.options(),
        }))
    }

    /// The `/api/chat` body for the stateless streaming path.
    pub(crate) fn stream_body(&self, request: &ChatRequest) -> serde_json::Value {
        json!({
            "model": self.model,
            "stream": true,
            "messages": [
                { "role": "system", "content": request.system },
                { "role": "user", "content": request.user },
            ],
            "options": self.options(),
        })
    }

    /// Start a POST, attaching the Bearer header on the cloud path.
    fn post(&self, url: &str) -> reqwest::RequestBuilder {
        let req = self.http.post(url);
        match &self.api_key {
            Some(k) => req.bearer_auth(k),
            None => req,
        }
    }
}

// DET-PAP-013 / issue #988: the allowlisted transport facts are shared with
// the xAI transport (issue #871) in `crate::llm::transport_diagnostics`.
use crate::llm::transport_diagnostics::{causes as transport_causes, flags as transport_flags};

fn write_transport_diagnostic(
    writer: &mut impl std::io::Write,
    operation: &'static str,
    started: std::time::Instant,
    error: &reqwest::Error,
) -> std::io::Result<()> {
    let record = json!({"schema":1,"event":"ollama_transport_failure",
        "operation":operation,"elapsed_us":started.elapsed().as_micros(),
        "flags":transport_flags(error),"causes":transport_causes(error)});
    serde_json::to_writer(&mut *writer, &record)?;
    writeln!(writer)
}

impl OllamaClient {
    fn transport_unavailable(
        &self,
        operation: &'static str,
        started: std::time::Instant,
        error: reqwest::Error,
    ) -> LlmError {
        // stderr is process-private; a recording failure cannot replace the
        // original provider result. Existing user-visible text stays exact.
        let _ =
            write_transport_diagnostic(&mut std::io::stderr().lock(), operation, started, &error);
        // DET-PAP-403: an unreachable Ollama may answer later.
        LlmError::transient(LlmError::Unavailable(format!(
            "cannot reach Ollama at {}: {error}.{}",
            self.base_url,
            self.hint(" Is `ollama serve` running?".into())
        )))
    }
}

/// Ollama states its counts at the response root and publishes no total
/// (DET-PAP-094); `TokenUsage::consumed` derives one from the two parts. The
/// cache-read count is `prompt_eval_cached_count`, when stated (issue #926).
pub(crate) fn parse_usage(value: &serde_json::Value) -> Option<TokenUsage> {
    TokenUsage::from_fields(
        value,
        "prompt_eval_count",
        "eval_count",
        None,
        crate::llm::token_count(value, "prompt_eval_cached_count"),
    )
}

#[derive(Debug)]
pub(crate) struct OllamaChunk {
    pub content: String,
    pub done: bool,
}

/// Parse one NDJSON line of an Ollama /api/chat streaming response.
/// Every malformed shape is an explicit protocol error — no silent skip.
pub(crate) fn parse_chunk(line: &str) -> Result<OllamaChunk, LlmError> {
    let value: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| LlmError::Protocol(format!("invalid NDJSON from Ollama: {e}: {line}")))?;
    if let Some(err) = value.get("error").and_then(|e| e.as_str()) {
        return Err(LlmError::Protocol(format!("Ollama error: {err}")));
    }
    let done = value
        .get("done")
        .and_then(|d| d.as_bool())
        .ok_or_else(|| LlmError::Protocol(format!("missing 'done' in Ollama chunk: {line}")))?;
    let content = value
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    Ok(OllamaChunk { content, done })
}

/// Parse Ollama's non-streaming /api/chat response into a tool-chat step.
/// Tool calls take precedence over content when both are present.
pub(crate) fn parse_tool_response(value: &serde_json::Value) -> Result<ToolChatResponse, LlmError> {
    if let Some(err) = value.get("error").and_then(|e| e.as_str()) {
        return Err(LlmError::Protocol(format!("Ollama error: {err}")));
    }
    let message = value
        .get("message")
        .ok_or_else(|| LlmError::Protocol("Ollama response has no message".into()))?;
    if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
        if !calls.is_empty() {
            let mut parsed = Vec::new();
            for (i, call) in calls.iter().enumerate() {
                let func = call
                    .get("function")
                    .ok_or_else(|| LlmError::Protocol("tool_call without function".into()))?;
                let name = func
                    .get("name")
                    .and_then(|n| n.as_str())
                    .ok_or_else(|| LlmError::Protocol("tool_call without name".into()))?
                    .to_string();
                // Ollama sends arguments as an object (occasionally as a JSON string).
                let arguments = match func.get("arguments") {
                    Some(serde_json::Value::String(s)) => serde_json::from_str(s)
                        .map_err(|e| LlmError::Protocol(format!("bad tool arguments JSON: {e}")))?,
                    Some(v) => v.clone(),
                    None => serde_json::json!({}),
                };
                let id = call
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("call_{i}"));
                // Issue #926: the thinking that led to these calls goes back
                // with them on the next tool turn, as Ollama's guide asks.
                let meta = message
                    .get("thinking")
                    .and_then(|t| t.as_str())
                    .filter(|t| !t.is_empty())
                    .map(|thinking| serde_json::json!({ "thinking": thinking }));
                parsed.push(ToolCall {
                    id,
                    name,
                    arguments,
                    meta,
                });
            }
            return Ok(ToolChatResponse::Calls(parsed));
        }
    }
    if let Some(reason) = value
        .get("done_reason")
        .and_then(|v| v.as_str())
        .filter(|reason| matches!(*reason, "tool_calls" | "function_call"))
    {
        let mut fields = Vec::new();
        if message
            .get("thinking")
            .and_then(|t| t.as_str())
            .is_some_and(|t| !t.is_empty())
        {
            fields.push("thinking");
        }
        if message
            .get("content")
            .and_then(|c| c.as_str())
            .is_some_and(|c| !c.is_empty())
        {
            fields.push("content");
        }
        let received = if fields.is_empty() {
            "none".to_string()
        } else {
            fields.join(", ")
        };
        return Err(LlmError::Protocol(format!(
            "Ollama stopped for {reason} without any tool calls (received: {received})"
        )));
    }
    let content = message
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    // REQ-PAP-021 / DET-PAP-013: content is not a native tool channel.
    // Preserve examples and malformed invocations for the shared loop; never
    // invent calls by extracting arguments from ordinary assistant text.
    Ok(ToolChatResponse::Message(content))
}

/// Printed invocation markers are withheld from incremental display. They
/// grant no execution authority: final content remains a Message and the
/// shared authoring loop can request a real native call.
const RECOVERY_MARKERS: [&str; 2] = ["<tool_call>", "<function="];

/// Display gate for streamed local-model content (DET-PAP-013 6, DD-127):
/// forwards prose as it arrives, withholds a tail that is still a plausible
/// prefix of a recovery marker until it is disambiguated, and stops forwarding
/// permanently once a marker is confirmed. The accumulated content itself is
/// untouched — classification and replies behave exactly as on the whole path.
#[derive(Default)]
pub(crate) struct DisplayGate {
    sent: usize,
    stopped: bool,
}

impl DisplayGate {
    /// The newly displayable slice of `content` (the full accumulated text),
    /// or `None` when nothing new may show yet.
    pub(crate) fn advance<'a>(&mut self, content: &'a str) -> Option<&'a str> {
        if self.stopped {
            return None;
        }
        let confirmed = RECOVERY_MARKERS
            .iter()
            .filter_map(|marker| content.find(marker))
            .min();
        let end = match confirmed {
            Some(at) => {
                self.stopped = true;
                at
            }
            None => {
                // Hold back from the first '<' whose tail could still grow
                // into a marker; anything already disambiguated flows on.
                let mut end = content.len();
                let mut from = self.sent;
                while let Some(offset) = content[from..].find('<') {
                    let at = from + offset;
                    let tail = &content[at..];
                    if RECOVERY_MARKERS
                        .iter()
                        .any(|marker| marker.len() > tail.len() && marker.starts_with(tail))
                    {
                        end = at;
                        break;
                    }
                    from = at + 1;
                }
                end
            }
        };
        if end <= self.sent {
            return None;
        }
        let fresh = &content[self.sent..end];
        self.sent = end;
        Some(fresh)
    }
}

#[async_trait::async_trait]
impl LlmClient for OllamaClient {
    fn name(&self) -> String {
        let kind = if self.api_key.is_some() {
            "ollama-cloud"
        } else {
            "ollama"
        };
        format!("{kind}/{}", self.model)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn context_window(&self) -> Option<u64> {
        self.requested_context()
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.ensure_context_discovered().await;
        let url = format!("{}/api/chat", self.base_url.trim_end_matches('/'));
        let body = self.tool_body(&messages, tools)?;
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] ollama chat_tools: POST {url} model={} messages={} tools={}",
                self.model,
                messages.len(),
                tools.len(),
            );
        }
        let started = std::time::Instant::now();
        let response = self.post(&url).json(&body).send().await.map_err(|e| {
            let err = self.transport_unavailable("chat_tools", started, e);
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] ollama chat_tools: request failed: {err}");
            }
            err
        })?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            let err = LlmError::transient_if(
                status,
                LlmError::Unavailable(format!(
                    "Ollama returned {status}: {text}.{}",
                    self.hint(format!(
                        " Is the model '{}' pulled and tool-capable?",
                        self.model
                    ))
                )),
            );
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] ollama chat_tools: {err}");
            }
            return Err(err);
        }
        let raw_text = response.text().await.map_err(|e| {
            LlmError::transient(LlmError::Protocol(format!(
                "cannot read Ollama response: {e}"
            )))
        })?;
        if crate::debug_enabled() {
            eprintln!("[papyrus-debug] ollama chat_tools: raw response = {raw_text}");
        }
        let value: serde_json::Value = serde_json::from_str(&raw_text)
            .map_err(|e| LlmError::Protocol(format!("invalid Ollama response: {e}")))?;
        let parsed = parse_tool_response(&value);
        if crate::debug_enabled() {
            eprintln!("[papyrus-debug] ollama chat_tools: parsed = {parsed:?}");
        }
        parsed.map(|response| ToolChatStep::new(response, parse_usage(&value)))
    }

    /// DET-PAP-013 6 (DD-127): the tool body with `stream: true`, chunks
    /// accumulated into the exact non-streaming response shape — structured
    /// calls, non-executable content, and usage behave byte-for-byte as the whole
    /// path — with content displayed through the recovery-marker gate.
    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        self.ensure_context_discovered().await;
        let url = format!("{}/api/chat", self.base_url.trim_end_matches('/'));
        let mut body = self.tool_body(&messages, tools)?;
        body["stream"] = json!(true);
        let started = std::time::Instant::now();
        let response = self
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| self.transport_unavailable("chat_tools_stream", started, e))?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!(
                    "Ollama returned {status}: {text}.{}",
                    self.hint(format!(
                        " Is the model '{}' pulled and tool-capable?",
                        self.model
                    ))
                )),
            ));
        }
        let mut content = String::new();
        let mut thinking = String::new();
        let mut calls: Vec<serde_json::Value> = Vec::new();
        let mut last: Option<serde_json::Value> = None;
        let mut saw_done = false;
        let mut gate = DisplayGate::default();
        let mut bytes = response.bytes_stream();
        let mut buffer = String::new();
        let digest = |line: &str,
                      content: &mut String,
                      thinking: &mut String,
                      calls: &mut Vec<serde_json::Value>,
                      last: &mut Option<serde_json::Value>,
                      gate: &mut DisplayGate|
         -> Result<bool, LlmError> {
            let value: serde_json::Value = serde_json::from_str(line).map_err(|e| {
                LlmError::Protocol(format!("invalid NDJSON from Ollama: {e}: {line}"))
            })?;
            if let Some(err) = value.get("error").and_then(|e| e.as_str()) {
                return Err(LlmError::Protocol(format!("Ollama error: {err}")));
            }
            if let Some(text) = value["message"]["thinking"]
                .as_str()
                .filter(|text| !text.is_empty())
            {
                thinking.push_str(text);
                (streams.reasoning_summary)(text);
            }
            if let Some(text) = value["message"]["content"].as_str() {
                content.push_str(text);
                if let Some(fresh) = gate.advance(content) {
                    (streams.output)(fresh);
                }
            }
            if let Some(chunk_calls) = value["message"]["tool_calls"].as_array() {
                calls.extend(chunk_calls.iter().cloned());
            }
            let done = value["done"].as_bool().unwrap_or(false);
            *last = Some(value);
            Ok(done)
        };
        'outer: while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(|e| {
                LlmError::transient(LlmError::Protocol(format!("Ollama stream aborted: {e}")))
            })?;
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(newline) = buffer.find('\n') {
                let line = buffer[..newline].trim().to_string();
                buffer.drain(..=newline);
                if line.is_empty() {
                    continue;
                }
                if digest(
                    &line,
                    &mut content,
                    &mut thinking,
                    &mut calls,
                    &mut last,
                    &mut gate,
                )? {
                    saw_done = true;
                    break 'outer;
                }
            }
        }
        // A response whose final line arrives without a trailing newline is
        // still one chunk — a single-body NDJSON answer is exactly that.
        let trailing = buffer.trim().to_string();
        if !trailing.is_empty() && !saw_done {
            saw_done = digest(
                &trailing,
                &mut content,
                &mut thinking,
                &mut calls,
                &mut last,
                &mut gate,
            )?;
        }
        // The final done:true chunk carries the counts at its root; rebuild
        // the whole-response shape on it so the established parsers decide.
        let mut value =
            last.ok_or_else(|| LlmError::Protocol("Ollama stream ended without any chunk".into()))?;
        if !saw_done && content.is_empty() && calls.is_empty() {
            let received = if thinking.is_empty() {
                "none"
            } else {
                "thinking"
            };
            return Err(LlmError::transient(LlmError::Protocol(format!(
                "Ollama stream ended before completion (received: {received})"
            ))));
        }
        value["message"] = json!({ "content": content });
        if !thinking.is_empty() {
            value["message"]["thinking"] = json!(thinking);
        }
        if !calls.is_empty() {
            value["message"]["tool_calls"] = json!(calls);
        }
        parse_tool_response(&value).map(|response| ToolChatStep::new(response, parse_usage(&value)))
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        self.ensure_context_discovered().await;
        let url = format!("{}/api/chat", self.base_url.trim_end_matches('/'));
        let body = self.stream_body(&request);
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] ollama chat_stream: POST {url} model={}",
                self.model
            );
        }
        let started = std::time::Instant::now();
        let response = self.post(&url).json(&body).send().await.map_err(|e| {
            let err = self.transport_unavailable("chat_stream", started, e);
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] ollama chat_stream: request failed: {err}");
            }
            err
        })?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            let err = LlmError::transient_if(
                status,
                LlmError::Unavailable(format!(
                    "Ollama returned {status}: {text}.{}",
                    self.hint(format!(" Is the model '{}' pulled?", self.model))
                )),
            );
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] ollama chat_stream: {err}");
            }
            return Err(err);
        }

        let mut bytes = response.bytes_stream();
        let stream = async_stream::stream! {
            let mut buffer = String::new();
            while let Some(chunk) = bytes.next().await {
                let chunk = match chunk {
                    Ok(c) => c,
                    Err(e) => {
                        yield Err(LlmError::transient(LlmError::Protocol(format!("Ollama stream aborted: {e}"))));
                        return;
                    }
                };
                buffer.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(newline) = buffer.find('\n') {
                    let line = buffer[..newline].trim().to_string();
                    buffer.drain(..=newline);
                    if line.is_empty() {
                        continue;
                    }
                    match parse_chunk(&line) {
                        Err(e) => {
                            yield Err(e);
                            return;
                        }
                        Ok(parsed) => {
                            if !parsed.content.is_empty() {
                                yield Ok(parsed.content);
                            }
                            if parsed.done {
                                return;
                            }
                        }
                    }
                }
            }
        };
        Ok(Box::pin(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_968_ollama_marks_temporary_failures() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
        // COUNTEREXAMPLE: a busy Ollama answer is not marked temporary, or
        // a refused request (400, 401) is.
        for (status, temporary) in crate::llm::UT_PAP_968_STATUSES {
            let base = crate::llm::status_endpoint(status).await;
            let client = OllamaClient::new(base, "llama-test".into());
            let error = client
                .chat_tools(vec![ToolMessage::User("hello".into())], &[])
                .await
                .expect_err("scripted failure");
            assert_eq!(error.is_transient(), temporary, "{status}: {error}");
        }
    }

    /// UT-PAP-012 (traces to DET-PAP-013)
    #[test]
    fn ut_pap_012_ollama_chunk_parsing() {
        // Content chunk.
        let chunk = parse_chunk(r#"{"message":{"content":"Hel"},"done":false}"#).expect("chunk");
        assert_eq!(chunk.content, "Hel", "content must be extracted");
        assert!(!chunk.done, "done must be false");

        // Final chunk.
        let chunk = parse_chunk(r#"{"message":{"content":""},"done":true}"#).expect("chunk");
        assert!(chunk.done, "final chunk must report done");

        // Malformed input → explicit protocol errors.
        assert!(
            matches!(parse_chunk("not json"), Err(LlmError::Protocol(_))),
            "non-JSON line must be a protocol error"
        );
        assert!(
            matches!(
                parse_chunk(r#"{"unexpected":true}"#),
                Err(LlmError::Protocol(_))
            ),
            "chunk without 'done' must be a protocol error"
        );

        // Error field from Ollama.
        let err = parse_chunk(r#"{"error":"model 'nope' not found"}"#).unwrap_err();
        assert!(
            matches!(err, LlmError::Protocol(ref m) if m.contains("model 'nope' not found")),
            "Ollama error field must surface: {err}"
        );
    }

    /// UT-PAP-019 support (traces to DET-PAP-019): tool-response parsing.
    #[test]
    fn parse_tool_response_handles_calls_and_message() {
        // Tool call with object arguments.
        let v = serde_json::json!({
            "message": { "tool_calls": [
                { "function": { "name": "replace_element", "arguments": { "index": 1, "html": "<p>x</p>" } } }
            ] }
        });
        match parse_tool_response(&v).unwrap() {
            ToolChatResponse::Calls(calls) => {
                assert_eq!(calls[0].name, "replace_element");
                assert_eq!(calls[0].arguments["index"], 1);
            }
            _ => panic!("expected tool calls"),
        }

        // Arguments as a JSON string.
        let v = serde_json::json!({
            "message": { "tool_calls": [
                { "function": { "name": "get_outline", "arguments": "{}" } }
            ] }
        });
        assert!(matches!(
            parse_tool_response(&v).unwrap(),
            ToolChatResponse::Calls(_)
        ));

        // Plain message.
        let v = serde_json::json!({ "message": { "content": "All done." } });
        match parse_tool_response(&v).unwrap() {
            ToolChatResponse::Message(m) => assert_eq!(m, "All done."),
            _ => panic!("expected message"),
        }

        // Error field.
        let v = serde_json::json!({ "error": "boom" });
        assert!(matches!(
            parse_tool_response(&v),
            Err(LlmError::Protocol(_))
        ));
    }

    /// UT-PAP-012 step 6 (DET-PAP-013 6): the display gate, exhaustively.
    #[test]
    fn ut_pap_012_display_gate_keeps_marker_syntax_off_the_sink() {
        // Prose forwards as it arrives.
        let mut gate = DisplayGate::default();
        assert_eq!(gate.advance("Hello"), Some("Hello"));
        assert_eq!(gate.advance("Hello world"), Some(" world"));

        // A tail that could still become a marker is withheld…
        let mut gate = DisplayGate::default();
        assert_eq!(gate.advance("Sure! <"), Some("Sure! "));
        assert_eq!(
            gate.advance("Sure! <tool"),
            None,
            "still a plausible prefix"
        );
        // …released when it proves harmless…
        assert_eq!(
            gate.advance("Sure! <tools are neat"),
            Some("<tools are neat"),
            "a disambiguated tag flows on"
        );

        let mut gate = DisplayGate::default();
        assert_eq!(
            gate.advance("<t"),
            None,
            "'<t' could still become '<tool_call>'"
        );
        assert_eq!(
            gate.advance("<table>"),
            Some("<table>"),
            "'<table>' can never grow into a marker — released whole"
        );
        let mut gate = DisplayGate::default();
        assert_eq!(
            gate.advance("<p>hi</p>"),
            Some("<p>hi</p>"),
            "an already-disambiguated tag flows through untouched"
        );

        // A confirmed marker stops forwarding permanently, text after included.
        let mut gate = DisplayGate::default();
        assert_eq!(gate.advance("Sure!\n"), Some("Sure!\n"));
        assert_eq!(gate.advance("Sure!\n<function="), None);
        assert_eq!(gate.advance("Sure!\n<function=replace_document>"), None);
        assert_eq!(
            gate.advance("Sure!\n<function=replace_document><parameter=html>x"),
            None
        );
        let mut gate = DisplayGate::default();
        assert_eq!(
            gate.advance("<tool_call>{\"name\":\"x\"}</tool_call> done"),
            None
        );
    }

    /// UT-PAP-012 step 5 (DET-PAP-013 6): streamed tool steps against a local
    /// NDJSON mock resolve to the same contract as the whole path.
    #[tokio::test]
    async fn ut_pap_012_streams_tool_steps_over_ndjson() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Clone, Default)]
        struct Mode {
            case: std::sync::Arc<AtomicUsize>,
        }
        async fn chat(
            axum::extract::State(mode): axum::extract::State<Mode>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            assert_eq!(body["stream"], true);
            assert_eq!(body["options"]["num_ctx"], 16384);
            let lines: Vec<serde_json::Value> = match mode.case.load(Ordering::SeqCst) {
                // Structured: content narration, then a complete call chunk.
                0 => vec![
                    json!({"message":{"content":"I'll "},"done":false}),
                    json!({"message":{"content":"check."},"done":false}),
                    json!({"message":{"content":"","tool_calls":[{"id":"call_live","function":{"name":"get_outline","arguments":{}}}]},"done":false}),
                    json!({"message":{"content":""},"done":true,"prompt_eval_count":253,"eval_count":12}),
                ],
                // Content-only reply.
                1 => vec![
                    json!({"message":{"content":"All "},"done":false}),
                    json!({"message":{"content":"done."},"done":true,"prompt_eval_count":9,"eval_count":2}),
                ],
                // Printed function wrapper is content, never a native call.
                2 => vec![
                    json!({"message":{"content":"Sure!\n<function=replace_document>"},"done":false}),
                    json!({"message":{"content":"<parameter=html><p>x</p></parameter></function>"},"done":true,"prompt_eval_count":5,"eval_count":3}),
                ],
                _ => vec![
                    json!({"message":{"content":"Sure!\n<tool_call>"},"done":false}),
                    json!({"message":{"content":r#"{"name":"replace_document","arguments":{"html":"<p>x</p>"}}</tool_call>"#},"done":true,"prompt_eval_count":5,"eval_count":3}),
                ],
            };
            let ndjson = lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>();
            axum::response::Response::builder()
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from(ndjson))
                .unwrap()
        }
        let mode = Mode::default();
        let app = axum::Router::new()
            .route("/api/chat", axum::routing::post(chat))
            .with_state(mode.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OllamaClient::new(format!("http://{address}"), "qwen3-coder:30b".into());
        let seen = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |text: &str| seen.lock().unwrap().push(text.to_string());

        // Case 0: structured call, id preserved, counts from the done chunk.
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("streamed step");
        assert_eq!(seen.lock().unwrap().join(""), "I'll check.");
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("calls")
        };
        assert_eq!(calls[0].id, "call_live", "chunk-carried ids survive");
        assert_eq!(calls[0].name, "get_outline");
        assert_eq!(step.usage.expect("counts stated").consumed(), Some(265));

        // Case 1: a plain reply streams and resolves to Message.
        mode.case.store(1, Ordering::SeqCst);
        seen.lock().unwrap().clear();
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("streamed step");
        assert_eq!(seen.lock().unwrap().join(""), "All done.");
        assert!(
            matches!(step.response, ToolChatResponse::Message(ref text) if text == "All done.")
        );

        // CONFORMANCE: REQ-PAP-021 / UT-PAP-012
        // COUNTEREXAMPLE: chunked printed wrappers become executable Calls.
        for (case, expected) in [
            (2, "Sure!\n<function=replace_document><parameter=html><p>x</p></parameter></function>"),
            (3, "Sure!\n<tool_call>{\"name\":\"replace_document\",\"arguments\":{\"html\":\"<p>x</p>\"}}</tool_call>"),
        ] {
            mode.case.store(case, Ordering::SeqCst);
            seen.lock().unwrap().clear();
            let step = client.chat_tools_stream(vec![ToolMessage::User("go".into())], &[], ToolStreamSinks::output_only(&sink)).await.expect("streamed step");
            assert_eq!(seen.lock().unwrap().join(""), "Sure!\n");
            assert!(matches!(step.response, ToolChatResponse::Message(actual) if actual == expected));
            let usage=step.usage.expect("stated counts");
            assert_eq!(usage.input,Some(5)); assert_eq!(usage.output,Some(3)); assert_eq!(usage.consumed(),Some(8));
        }
    }

    /// Issue #926: Ollama Cloud asks for no local-sized window, sends the
    /// thinking back with its tool calls, reads cache hits, and never tells a
    /// cloud user to run `ollama serve`.
    #[tokio::test]
    async fn ut_pap_765_ollama_cloud_window_thinking_cache_and_hints() {
        // CONFORMANCE: REQ-PAP-039 / UT-PAP-765
        // COUNTEREXAMPLE: the pre-#926 client sends `num_ctx: 16384` to
        // https://ollama.com, rebuilds the next assistant tool message without
        // `thinking`, reports no cached count, and says "Is `ollama serve`
        // running?" to a cloud user.
        let cloud = OllamaClient::with_api_key(
            "https://ollama.com".into(),
            "glm-5.2:cloud".into(),
            "k".into(),
        );
        let local = OllamaClient::new("http://127.0.0.1:11434".into(), "m".into());
        let declared_cloud =
            OllamaClient::with_api_key("https://ollama.com".into(), "m".into(), "k".into())
                .with_context_window(Some(262_144));
        let request = ChatRequest {
            system: "s".into(),
            user: "u".into(),
        };
        let user = [ToolMessage::User("hi".into())];
        assert_eq!(cloud.tool_body(&user, &[]).unwrap()["options"], json!({}));
        assert_eq!(cloud.stream_body(&request)["options"], json!({}));
        assert_eq!(
            cloud.context_window(),
            None,
            "no window is requested, so none is reported"
        );
        assert_eq!(
            local.tool_body(&user, &[]).unwrap()["options"],
            json!({"num_ctx":16384})
        );
        assert_eq!(local.context_window(), Some(16_384));
        assert_eq!(
            declared_cloud.tool_body(&user, &[]).unwrap()["options"],
            json!({"num_ctx":262144})
        );
        assert_eq!(declared_cloud.context_window(), Some(262_144));

        // Thinking travels with the calls, whole path and streamed path alike.
        let whole = parse_tool_response(
            &json!({"message":{"thinking":"plan","content":"","tool_calls":[
            {"function":{"name":"get_outline","arguments":{}}}]},"done":true}),
        )
        .unwrap();
        let ToolChatResponse::Calls(calls) = whole else {
            panic!("calls")
        };
        assert_eq!(calls[0].meta, Some(json!({"thinking":"plan"})));
        let replay = cloud
            .tool_body(
                &[
                    ToolMessage::User("go".into()),
                    ToolMessage::AssistantToolCalls(calls),
                    ToolMessage::ToolResult {
                        call_id: "call_0".into(),
                        name: "get_outline".into(),
                        content: "outline".into(),
                    },
                ],
                &[],
            )
            .unwrap();
        assert_eq!(
            replay["messages"][1],
            json!({"role":"assistant","content":"","thinking":"plan","tool_calls":[{"function":{"name":"get_outline","arguments":{}}}]})
        );
        assert_eq!(
            replay["messages"][2],
            json!({"role":"tool","tool_name":"get_outline","content":"outline"})
        );
        let without = parse_tool_response(&json!({"message":{"content":"","tool_calls":[
            {"function":{"name":"get_outline","arguments":{}}}]},"done":true}))
        .unwrap();
        let ToolChatResponse::Calls(plain) = without else {
            panic!("calls")
        };
        assert_eq!(plain[0].meta, None, "no thinking, nothing invented");

        async fn chat() -> axum::response::Response {
            let ndjson = [
                json!({"message":{"thinking":"Look "},"done":false}),
                json!({"message":{"thinking":"first."},"done":false}),
                json!({"message":{"content":"","tool_calls":[{"function":{"name":"get_outline","arguments":{}}}]},"done":true,
                    "prompt_eval_count":40,"prompt_eval_cached_count":32,"eval_count":5}),
            ]
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
            axum::response::Response::builder()
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from(ndjson))
                .unwrap()
        }
        let app = axum::Router::new().route("/api/chat", axum::routing::post(chat));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let streamed =
            OllamaClient::with_api_key(format!("http://{address}"), "m".into(), "k".into());
        let ignore = |_: &str| {};
        let step = streamed
            .chat_tools_stream(
                user.to_vec(),
                &[],
                ToolStreamSinks {
                    output: &ignore,
                    reasoning_summary: &ignore,
                    ..ToolStreamSinks::silent()
                },
            )
            .await
            .unwrap();
        let ToolChatResponse::Calls(streamed_calls) = step.response else {
            panic!("calls")
        };
        assert_eq!(
            streamed_calls[0].meta,
            Some(json!({"thinking":"Look first."}))
        );
        let usage = step.usage.expect("stated counts");
        assert_eq!(
            (usage.input, usage.output, usage.cached),
            (Some(40), Some(5), Some(32))
        );

        // Failures: a cloud user is never told to start or pull a local model.
        let unreachable =
            OllamaClient::with_api_key("http://127.0.0.1:1".into(), "m".into(), "k".into());
        let error = unreachable
            .chat_tools(user.to_vec(), &[])
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("cannot reach Ollama at http://127.0.0.1:1"),
            "{error}"
        );
        assert!(
            !error.contains("ollama serve") && !error.contains("pulled"),
            "{error}"
        );
        let local_unreachable = OllamaClient::new("http://127.0.0.1:1".into(), "m".into());
        let local_error = local_unreachable
            .chat_tools(user.to_vec(), &[])
            .await
            .unwrap_err()
            .to_string();
        assert!(
            local_error.ends_with("Is `ollama serve` running?"),
            "{local_error}"
        );
    }

    // CONFORMANCE: REQ-PAP-123 / UT-PAP-108
    // CONFORMANCE: REQ-PAP-039 / UT-PAP-765
    // COUNTEREXAMPLE: local Ollama ignores `/api/show` `context_length` and clamps `num_ctx` to 16384, Modelfile `num_ctx` loses to `model_info`, or explicit `context_window`/cloud clients probe `/api/show`.
    #[tokio::test]
    async fn ut_pap_108_ollama_live_show_context_discovery() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Clone)]
        struct ShowState {
            mode: std::sync::Arc<AtomicUsize>,
            show_hits: std::sync::Arc<AtomicUsize>,
            seen_ctx: std::sync::Arc<std::sync::Mutex<Vec<Option<u64>>>>,
        }
        async fn show(
            axum::extract::State(state): axum::extract::State<ShowState>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            state.show_hits.fetch_add(1, Ordering::SeqCst);
            assert!(body["model"].is_string());
            match state.mode.load(Ordering::SeqCst) {
                0 => axum::response::Response::builder()
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        json!({"model_info": {"qwen3.context_length": 131072}}).to_string(),
                    ))
                    .unwrap(),
                1 => axum::response::Response::builder()
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        json!({
                            "parameters": "temperature 0.7\nnum_ctx 65536",
                            "model_info": {"llama.context_length": 131072}
                        })
                        .to_string(),
                    ))
                    .unwrap(),
                _ => axum::response::Response::builder()
                    .status(500)
                    .body(axum::body::Body::from("down"))
                    .unwrap(),
            }
        }
        async fn chat(
            axum::extract::State(state): axum::extract::State<ShowState>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            state
                .seen_ctx
                .lock()
                .unwrap()
                .push(body["options"]["num_ctx"].as_u64());
            let ndjson = json!({"message":{"content":"ok"},"done":true}).to_string() + "\n";
            axum::response::Response::builder()
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from(ndjson))
                .unwrap()
        }
        let state = ShowState {
            mode: std::sync::Arc::new(AtomicUsize::new(0)),
            show_hits: std::sync::Arc::new(AtomicUsize::new(0)),
            seen_ctx: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        let app = axum::Router::new()
            .route("/api/show", axum::routing::post(show))
            .route("/api/chat", axum::routing::post(chat))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("http://{address}");

        let discovered = OllamaClient::new(url.clone(), "qwen3:32b".into());
        let ignore = |_: &str| {};
        discovered
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&ignore),
            )
            .await
            .unwrap();
        assert_eq!(discovered.context_window(), Some(131_072));
        discovered
            .chat_tools_stream(
                vec![ToolMessage::User("again".into())],
                &[],
                ToolStreamSinks::output_only(&ignore),
            )
            .await
            .unwrap();
        assert_eq!(
            state.show_hits.load(Ordering::SeqCst),
            1,
            "cached after 2xx"
        );

        state.mode.store(1, Ordering::SeqCst);
        let modelfile = OllamaClient::new(url.clone(), "custom:latest".into());
        modelfile
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&ignore),
            )
            .await
            .unwrap();
        assert_eq!(modelfile.context_window(), Some(65_536));
        assert_eq!(state.show_hits.load(Ordering::SeqCst), 2);

        state.mode.store(2, Ordering::SeqCst);
        let fallback = OllamaClient::new(url.clone(), "down:latest".into());
        fallback
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&ignore),
            )
            .await
            .unwrap();
        assert_eq!(fallback.context_window(), Some(16_384));
        assert_eq!(state.show_hits.load(Ordering::SeqCst), 3);

        let explicit =
            OllamaClient::new(url.clone(), "explicit".into()).with_context_window(Some(32_768));
        explicit
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&ignore),
            )
            .await
            .unwrap();
        let cloud = OllamaClient::with_api_key(url, "cloud:latest".into(), "k".into());
        cloud
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&ignore),
            )
            .await
            .unwrap();
        assert_eq!(
            state.show_hits.load(Ordering::SeqCst),
            3,
            "explicit context_window and cloud must skip /api/show"
        );
        assert_eq!(
            *state.seen_ctx.lock().unwrap(),
            vec![
                Some(131_072),
                Some(131_072),
                Some(65_536),
                Some(16_384),
                Some(32_768),
                None
            ]
        );
    }

    /// CONFORMANCE: REQ-PAP-239 / UT-PAP-323
    /// COUNTEREXAMPLE: message.thinking is forwarded through streams.output
    /// or stored as the step message.
    #[tokio::test]
    async fn ut_pap_323_ollama_thinking_goes_to_summary_sink() {
        async fn chat() -> axum::response::Response {
            let ndjson = [
                json!({"message":{"thinking":"Think."},"done":false}),
                json!({"message":{"content":"Answer."},"done":true,"prompt_eval_count":4,"eval_count":2}),
            ]
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
            axum::response::Response::builder()
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from(ndjson))
                .unwrap()
        }
        let app = axum::Router::new().route("/api/chat", axum::routing::post(chat));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OllamaClient::new(format!("http://{address}"), "qwen3:8b".into());
        let output = std::sync::Mutex::new(Vec::<String>::new());
        let summary = std::sync::Mutex::new(Vec::<String>::new());
        let on_output = |text: &str| output.lock().unwrap().push(text.to_string());
        let on_summary = |text: &str| summary.lock().unwrap().push(text.to_string());
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[],
                ToolStreamSinks {
                    output: &on_output,
                    reasoning_summary: &on_summary,
                    ..ToolStreamSinks::silent()
                },
            )
            .await
            .expect("streamed step");
        assert_eq!(summary.lock().unwrap().join(""), "Think.");
        assert_eq!(output.lock().unwrap().join(""), "Answer.");
        assert!(
            matches!(step.response, ToolChatResponse::Message(ref text) if text == "Answer."),
            "{:?}",
            step.response
        );
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_ollama_local_and_cloud_mcp_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: cloud and local tool projection diverge or an encoded
    // JSON string is parsed differently from an object-valued Ollama argument.

    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};

    for client in [
        OllamaClient::new("http://unused.invalid".into(), "local".into()),
        OllamaClient::with_api_key(
            "https://unused.invalid".into(),
            "cloud".into(),
            "never-sent".into(),
        ),
    ] {
        for count in [7, 128] {
            let specs = mcp_test_catalogue(count);
            let body = client
                .tool_body(&[ToolMessage::User("Read only".into())], &specs)
                .unwrap();
            assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
            for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
                assert_eq!(wire["function"]["name"], spec.name);
                assert_eq!(wire["function"]["description"], spec.description);
                assert_eq!(wire["function"]["parameters"], spec.parameters);
            }
        }
        for arguments in [
            mcp_test_envelope(),
            serde_json::json!(mcp_test_envelope().to_string()),
        ] {
            assert_mcp_test_call(parse_tool_response(&serde_json::json!({"message":{"role":"assistant","tool_calls":[{"id":"call_mcp","function":{"name":"mcp__fixture__tool_0","arguments":arguments}}]}})).unwrap());
        }
    }
}

#[cfg(test)]
#[test]
fn ut_pap_012_content_wrappers_never_become_native_calls() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-012
    // COUNTEREXAMPLE: an Ollama explanation containing a tool example mutates
    // the document because content is promoted to Calls by the adapter.
    for text in [
        r#"<tool_call>{"name":"replace_document","arguments":{"html":"Never execute"}}</tool_call>"#,
        "<function=replace_document><parameter=html>Never execute</parameter></function>",
        "An example: <function=replace_document><parameter=html>x</parameter></function>",
        "```xml\n<function=replace_document><parameter=html>x</parameter></function>\n```",
        "`<tool_call>{\"name\":\"replace_document\",\"arguments\":{}}</tool_call>`",
        "<function=replace_document><parameter=html>unclosed",
        "Normal answer",
        "",
    ] {
        let value = json!({"message":{"content":text}});
        assert!(
            matches!(parse_tool_response(&value).unwrap(), ToolChatResponse::Message(actual) if actual == text)
        );
        for native in [serde_json::Value::Null, json!([])] {
            let value = json!({"message":{"content":text,"tool_calls":native}});
            assert!(
                matches!(parse_tool_response(&value).unwrap(), ToolChatResponse::Message(actual) if actual == text),
                "{text}"
            );
        }
        let value = json!({"message":{"content":text,"tool_calls":[{"id":"native-id","function":{"name":"get_outline","arguments":{}}}]}});
        let ToolChatResponse::Calls(calls) = parse_tool_response(&value).unwrap() else {
            panic!("native call lost")
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "native-id");
        assert_eq!(calls[0].name, "get_outline");
        assert_eq!(calls[0].arguments, json!({}));
        assert_eq!(calls[0].meta, None);
    }
}

#[cfg(test)]
mod transport_diagnostic_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::process::Command;
    use std::time::{Duration, Instant};

    const CHILD: &str =
        "llm::ollama::transport_diagnostic_tests::ut_pap_012_transport_diagnostics_child";
    const CANARIES: &[&str] = &[
        "URL_USER_PRIVATE",
        "URL_PASSWORD_PRIVATE",
        "URL_PATH_PRIVATE",
        "URL_QUERY_PRIVATE",
        "URL_FRAGMENT_PRIVATE",
        "KEY_PRIVATE",
        "MODEL_PRIVATE",
        "PAYLOAD_PRIVATE",
        "HEADER_PRIVATE",
        "MALFORMED_PRIVATE",
    ];

    #[tokio::test]
    async fn ut_pap_012_transport_diagnostics_child() {
        let Ok(base) = std::env::var("PAPYRUS_OLLAMA_DIAGNOSTIC_CHILD") else {
            return;
        };
        #[cfg(unix)]
        if std::env::var_os("PAPYRUS_OLLAMA_DIAGNOSTIC_CLOSE_STDERR").is_some() {
            // Actual recording failure, not a substitute writer implementation.
            use std::os::fd::AsRawFd;
            let read_only = std::fs::File::open("/dev/null").unwrap();
            assert_eq!(
                unsafe { libc::dup2(read_only.as_raw_fd(), libc::STDERR_FILENO) },
                libc::STDERR_FILENO
            );
        }
        let client =
            OllamaClient::with_api_key(base.clone(), "MODEL_PRIVATE".into(), "KEY_PRIVATE".into());
        for operation in ["chat_tools", "chat_tools_stream", "chat_stream"] {
            let messages = vec![ToolMessage::User("PAYLOAD_PRIVATE".into())];
            let error = match operation {
                "chat_tools" => client.chat_tools(messages, &[]).await.err(),
                "chat_tools_stream" => client
                    .chat_tools_stream(messages, &[], ToolStreamSinks::output_only(&|_| {}))
                    .await
                    .err(),
                _ => client
                    .chat_stream(ChatRequest {
                        system: "HEADER_PRIVATE".into(),
                        user: "PAYLOAD_PRIVATE".into(),
                    })
                    .await
                    .err(),
            }
            .expect("actual local transport must fail");
            let LlmError::Unavailable(text) = error.inner().clone() else {
                panic!("wrong original error class")
            };
            // Preserve the original message template, including the configured
            // endpoint; private diagnostics must not inherit any of these bytes.
            assert!(text.starts_with(&format!(
                "cannot reach Ollama at {base}: error sending request for url ("
            )));
            // Issue #926: this is an Ollama Cloud client, so no local-server hint.
            assert!(text.ends_with(")."), "{text}");
            assert!(!text.contains("ollama serve"), "{text}");
        }
    }

    fn child(port: u16, close_stderr: bool) -> std::process::Output {
        let endpoint = format!("http://URL_USER_PRIVATE:URL_PASSWORD_PRIVATE@127.0.0.1:{port}/URL_PATH_PRIVATE?URL_QUERY_PRIVATE#URL_FRAGMENT_PRIVATE");
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", CHILD, "--nocapture"])
            .env("PAPYRUS_OLLAMA_DIAGNOSTIC_CHILD", endpoint)
            .env_remove("PAPYRUS_DEBUG");
        if close_stderr {
            command.env("PAPYRUS_OLLAMA_DIAGNOSTIC_CLOSE_STDERR", "1");
        }
        let output = command.output().expect("child executes actual provider");
        assert!(
            output.status.success(),
            "diagnostic child failed: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        output
    }

    fn assert_records(output: &std::process::Output, connect: bool) {
        let text = String::from_utf8(output.stderr.clone()).unwrap();
        for secret in CANARIES {
            assert!(!text.contains(secret), "diagnostic leaked {secret}");
        }
        assert!(!text.contains("http://"));
        let records: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("one structured stderr record per line"))
            .collect();
        assert_eq!(
            records.len(),
            3,
            "all three actual send branches must record once"
        );
        let root_flags = json!({"builder":false,"request":true,"connect":connect,
            "timeout":false,"body":false,"decode":false,"redirect":false,"status":false});
        for (record, operation) in
            records
                .iter()
                .zip(["chat_tools", "chat_tools_stream", "chat_stream"])
        {
            assert_eq!(
                record
                    .as_object()
                    .unwrap()
                    .keys()
                    .map(String::as_str)
                    .collect::<std::collections::BTreeSet<_>>(),
                std::collections::BTreeSet::from([
                    "causes",
                    "elapsed_us",
                    "event",
                    "flags",
                    "operation",
                    "schema"
                ])
            );
            assert_eq!(record["schema"], 1);
            assert_eq!(record["event"], "ollama_transport_failure");
            assert_eq!(record["operation"], operation);
            assert!(record["elapsed_us"].as_u64().is_some());
            assert_eq!(record["flags"], root_flags);
            let causes = record["causes"].as_array().unwrap();
            assert!(causes.len() >= 3);
            assert_eq!(
                causes[0],
                json!({"index":0,"kind":"reqwest","flags":root_flags})
            );
            assert_eq!(
                causes[1],
                json!({"index":1,"kind":"hyper_util","connect":connect})
            );
            for (index, cause) in causes.iter().enumerate() {
                assert_eq!(cause["index"], index);
            }
            if connect {
                // Windows reports WSAECONNREFUSED (issue #1169).
                let connection_refused = if cfg!(windows) {
                    10061
                } else {
                    libc::ECONNREFUSED
                };
                let io = causes
                    .iter()
                    .find(|cause| cause["kind"] == "io")
                    .expect("nested OS connection refusal retained");
                assert_eq!(
                    io,
                    &json!({"index":io["index"],"kind":"io",
                    "io_kind":"ConnectionRefused","raw_os_error":connection_refused})
                );
                for cause in &causes[2..causes.len() - 1] {
                    assert_eq!(cause, &json!({"index":cause["index"],"kind":"opaque"}));
                }
            } else {
                assert_eq!(
                    causes.len(),
                    3,
                    "parse error keeps the complete exact typed chain"
                );
                assert_eq!(
                    causes[2],
                    json!({"index":2,"kind":"hyper","flags":{
                    "parse":true,"parse_status":true,"parse_too_large":false,
                    "user":false,"canceled":false,"closed":false,"incomplete_message":false,
                    "body_write_aborted":false,"shutdown":false,"timeout":false}})
                );
            }
        }
    }

    #[test]
    fn ut_pap_012_transport_diagnostics_actual_refusal_and_malformed_response() {
        // CONFORMANCE: REQ-PAP-017 / UT-PAP-012
        // COUNTEREXAMPLE: the former generic error has no private cause record,
        // one send path is missed, or a nested URL/key/header/payload leaks.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert_records(&child(port, false), true);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut answered = 0;
            while answered < 3 && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        // Darwin accepted sockets inherit the listener's mode.
                        // Keep bounded accept without racing body arrival.
                        socket.set_nonblocking(false).unwrap();
                        #[cfg(unix)]
                        {
                            use std::os::fd::AsRawFd;
                            assert_eq!(
                                unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_GETFL) }
                                    & libc::O_NONBLOCK,
                                0
                            );
                        }
                        socket
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        let mut bytes = Vec::new();
                        let mut buffer = [0; 4096];
                        while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                            let count = socket.read(&mut buffer).unwrap();
                            assert!(count > 0);
                            bytes.extend_from_slice(&buffer[..count]);
                        }
                        assert!(bytes
                            .windows(b"KEY_PRIVATE".len())
                            .any(|part| part == b"KEY_PRIVATE"));
                        socket.write_all(b"HTTP/1.1 MALFORMED_PRIVATE\r\nX-Private: HEADER_PRIVATE\r\n\r\nPAYLOAD_PRIVATE").unwrap();
                        answered += 1;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                }
            }
            assert_eq!(
                answered, 3,
                "each actual send reached the malformed local endpoint"
            );
        });
        let output = child(port, false);
        server.join().unwrap();
        assert_records(&output, false);
    }

    #[test]
    fn ut_pap_012_transport_diagnostics_opaque_chain_and_recording_failure() {
        // CONFORMANCE: REQ-PAP-017 / UT-PAP-012
        // COUNTEREXAMPLE: opaque/IO messages leak, nullable errno disappears,
        // sources are truncated/reordered, or stderr failure changes outcome.
        #[derive(Debug)]
        struct PrivateCause(std::io::Error);
        impl std::fmt::Display for PrivateCause {
            fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                panic!("arbitrary private Display must never run")
            }
        }
        impl std::error::Error for PrivateCause {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let error = PrivateCause(std::io::Error::other(
            "KEY_PRIVATE http://URL_PASSWORD_PRIVATE PAYLOAD_PRIVATE",
        ));
        assert_eq!(
            transport_causes(&error),
            vec![
                json!({"index":0,"kind":"opaque"}),
                json!({"index":1,"kind":"io","io_kind":"Other","raw_os_error":null})
            ]
        );
        #[cfg(unix)]
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            let output = child(port, true);
            assert!(output.stderr.is_empty());
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_ollama_rejects_unclosed_thinking_stream_and_toolless_done_reason() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: Ollama silently returns Message("") when a stream stops
    // after thinking without done=true or when done_reason=tool_calls has no calls.
    let err_reason = parse_tool_response(&json!({
        "done": true,
        "done_reason": "tool_calls",
        "message": {"role": "assistant", "content": "", "thinking": "thinking only"}
    }))
    .unwrap_err();
    assert!(
        matches!(err_reason, LlmError::Protocol(ref m) if m.contains("tool_calls") && m.contains("thinking")),
        "got {err_reason}"
    );

    let app = axum::Router::new().route(
        "/api/chat",
        axum::routing::post(|| async {
            let ndjson = format!(
                "{}\n",
                json!({"message": {"thinking": "thinking without done"}, "done": false})
            );
            axum::response::Response::builder()
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from(ndjson))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OllamaClient::with_api_key(format!("http://{addr}"), "m".into(), "k".into());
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
        stream_err.is_transient(),
        "expected transient stream drop: {stream_err}"
    );
    assert!(
        stream_err.to_string().contains("thinking"),
        "expected received field in error: {stream_err}"
    );
}
