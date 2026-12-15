//! Peer-lent AI provider adapter (`LeasedLlmClient`, REQ-PAP-463, DET-PAP-487, issue #2336).
//!
//! Zero-proxy direct-to-LLM client:
//! 1. Authenticates to the lender's Store `KeyLeaseBox` using fresh hybrid
//!    (`Ed25519 + ML-DSA-65`) proof-of-possession sessions cached solely in RAM.
//! 2. Checks out `Share_Cloud` (32 random bytes) for one permitted turn into
//!    `Zeroizing<[u8; 32]>` RAM.
//! 3. Reconstructs the API key `K` in `Zeroizing<String>` RAM from `Share_P2P` +
//!    `Share_Cloud` + canonical lease AAD, immediately drops `Share_Cloud`, calls
//!    the locked LLM provider endpoint **directly from the borrower's machine**
//!    with redirects disabled and `GENERATION_TIMEOUT` (`7200s`), scrubs any
//!    reflected key on error, and zeroizes `K`.
//! 4. Submits ONLY integer `{ turn_seq, input_tokens, output_tokens, total_tokens }`
//!    back to `KeyLeaseBox` (`/usage`) so the lender sees live total turns and
//!    total tokens per borrower while prompts and replies never touch Store.

use std::sync::Arc;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures::StreamExt;
use serde_json::json;
use zeroize::Zeroizing;

use super::{
    ChatRequest, LlmClient, LlmError, TokenStream, TokenUsage, ToolCall, ToolChatResponse,
    ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};
use crate::key_leases::{
    allow_loopback_endpoint_for_tests, now_ms, reconstruct_api_key, validate_endpoint_url,
    BorrowedKeyLease, KeyLeaseStatus, KeyLeaseStore, SHARE_CLOUD_BYTES,
};
use crate::ledger::identity::NodeIdentity;
use crate::store_client::{KeyLeaseUsageRequest, StoreClient};

#[derive(Clone, Debug)]
struct CachedLeaseSession {
    token: String,
    expires_ms: u64,
}

#[derive(Clone)]
pub struct LeasedLlmClient {
    lease_id: String,
    store_origin: String,
    test_key: Option<String>,
    provider: String,
    model: String,
    lender_name: String,
    allow_file_uploads: bool,
    identity: Arc<NodeIdentity>,
    key_leases: Arc<KeyLeaseStore>,
    direct_http: reqwest::Client,
    session: Arc<tokio::sync::Mutex<Option<CachedLeaseSession>>>,
}

pub(crate) fn leased_direct_http_client() -> reqwest::Client {
    crate::http_client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(super::GENERATION_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("leased direct HTTP client")
}

fn scrub_secret(text: &str, secret: &str) -> String {
    let mut out = text.to_string();
    if secret.len() < 4 {
        return out.chars().take(512).collect();
    }
    out = out.replace(secret, "[REDACTED]");
    let b64 = URL_SAFE_NO_PAD.encode(secret.as_bytes());
    if b64.len() >= 4 {
        out = out.replace(&b64, "[REDACTED]");
    }
    out.chars().take(512).collect()
}

impl LeasedLlmClient {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lease_id: String,
        store_origin: String,
        test_key: Option<String>,
        provider: String,
        model: String,
        lender_name: String,
        allow_file_uploads: bool,
        identity: Arc<NodeIdentity>,
        key_leases: Arc<KeyLeaseStore>,
    ) -> Self {
        Self {
            lease_id,
            store_origin: store_origin.trim_end_matches('/').to_string(),
            test_key,
            provider,
            model,
            lender_name,
            allow_file_uploads,
            identity,
            key_leases,
            direct_http: leased_direct_http_client(),
            session: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    async fn get_session_token(&self, force_refresh: bool) -> Result<String, LlmError> {
        let mut guard = self.session.lock().await;
        let now = now_ms();
        if !force_refresh {
            if let Some(cached) = guard.as_ref() {
                if cached.expires_ms > now.saturating_add(5_000) {
                    return Ok(cached.token.clone());
                }
            }
        }
        *guard = None;
        let store =
            StoreClient::with_origin(&self.store_origin).with_test_key(self.test_key.clone());
        let opened = store
            .key_lease_session(&self.identity, &self.lease_id)
            .await
            .map_err(|err| {
                self.sync_status_from_store_code(&err.code);
                LlmError::Unavailable(self.friendly_store_error(&err.code, &err.message))
            })?;
        *guard = Some(CachedLeaseSession {
            token: opened.lease_token.clone(),
            expires_ms: opened.expires_ms,
        });
        Ok(opened.lease_token)
    }

    fn sync_status_from_store_code(&self, code: &str) {
        let next = match code {
            "lease_revoked" => Some(KeyLeaseStatus::Revoked),
            "lease_expired" => Some(KeyLeaseStatus::Expired),
            "ai_allowance_exhausted" | "lease_exhausted" => Some(KeyLeaseStatus::Exhausted),
            _ => None,
        };
        if let Some(status) = next {
            let _ = self.key_leases.set_borrowed_status(&self.lease_id, status);
        }
    }

    fn friendly_store_error(&self, code: &str, message: &str) -> String {
        match code {
            "lease_revoked" => format!("{} revoked access to this lent AI key.", self.lender_name),
            "lease_expired" => format!("This lent AI key from {} has expired.", self.lender_name),
            "ai_allowance_exhausted" | "lease_exhausted" => format!(
                "The turn allowance for this lent AI key from {} has been reached.",
                self.lender_name
            ),
            "ai_model_mismatch" => "This lent key does not allow the requested model.".to_string(),
            "ai_capability_forbidden" => {
                "This lent key does not allow that capability.".to_string()
            }
            _ if message.trim().is_empty() => format!("Lent AI key error ({code})."),
            _ => message.to_string(),
        }
    }

    fn load_usable_lease(&self) -> Result<BorrowedKeyLease, LlmError> {
        let Some(lease) = self
            .key_leases
            .get_borrowed(&self.lease_id)
            .map_err(|e| LlmError::Unavailable(e.to_string()))?
        else {
            return Err(LlmError::Unavailable(
                "This lent AI key is no longer available.".into(),
            ));
        };
        let now = now_ms();
        if lease.status == KeyLeaseStatus::Revoked {
            return Err(LlmError::Unavailable(format!(
                "{} revoked access to this lent AI key.",
                self.lender_name
            )));
        }
        if lease.status == KeyLeaseStatus::Expired || now >= lease.expires_ms {
            let _ = self
                .key_leases
                .set_borrowed_status(&self.lease_id, KeyLeaseStatus::Expired);
            return Err(LlmError::Unavailable(format!(
                "This lent AI key from {} has expired.",
                self.lender_name
            )));
        }
        if lease.turns_remaining() == 0 || lease.status == KeyLeaseStatus::Exhausted {
            let _ = self
                .key_leases
                .set_borrowed_status(&self.lease_id, KeyLeaseStatus::Exhausted);
            return Err(LlmError::Unavailable(format!(
                "The turn allowance for this lent AI key from {} has been reached.",
                self.lender_name
            )));
        }
        if !lease.is_usable(now) {
            return Err(LlmError::Unavailable(
                "This lent AI key requires disclosure approval before use.".into(),
            ));
        }
        if !lease.provider.eq_ignore_ascii_case(&self.provider) {
            return Err(LlmError::Unavailable(
                "This lent key provider does not match the lease.".into(),
            ));
        }
        if !lease.allowed_models.iter().any(|m| m == &self.model) {
            return Err(LlmError::Unavailable(
                "This lent key does not allow the requested model.".into(),
            ));
        }
        validate_endpoint_url(
            &lease.provider,
            Some(&lease.endpoint),
            lease.custom_endpoint,
            allow_loopback_endpoint_for_tests(),
        )
        .map_err(|e| LlmError::Unavailable(e.to_string()))?;
        crate::key_leases::validate_inference_geo(&lease.provider, lease.inference_geo.as_deref())
            .map_err(|e| LlmError::Unavailable(e.to_string()))?;
        Ok(lease)
    }

    async fn checkout_share(
        &self,
    ) -> Result<(Zeroizing<[u8; SHARE_CLOUD_BYTES]>, u32, String), LlmError> {
        let store =
            StoreClient::with_origin(&self.store_origin).with_test_key(self.test_key.clone());
        for attempt in 0..2 {
            let token = self.get_session_token(attempt > 0).await?;
            match store.key_lease_checkout(&self.lease_id, &token).await {
                Ok(checked) => {
                    let next_status = if checked.turns_remaining == 0 {
                        Some(KeyLeaseStatus::Exhausted)
                    } else {
                        Some(KeyLeaseStatus::Active)
                    };
                    let _ = self.key_leases.update_borrowed_turns_and_tokens(
                        &self.lease_id,
                        checked.turns_used,
                        next_status,
                        None,
                        None,
                        None,
                    );
                    let raw_cloud = URL_SAFE_NO_PAD
                        .decode(checked.share_cloud_b64.trim())
                        .map_err(|_| {
                            LlmError::Unavailable("Store returned invalid split-key share.".into())
                        })?;
                    let cloud_arr: [u8; SHARE_CLOUD_BYTES] =
                        raw_cloud.try_into().map_err(|_| {
                            LlmError::Unavailable(
                                "Store returned invalid split-key share length.".into(),
                            )
                        })?;
                    return Ok((
                        Zeroizing::new(cloud_arr),
                        checked.turn_seq,
                        checked.usage_report_token,
                    ));
                }
                Err(err) if err.code == "unauthorized" && attempt == 0 => {
                    continue;
                }
                Err(err) => {
                    self.sync_status_from_store_code(&err.code);
                    let mapped =
                        LlmError::Unavailable(self.friendly_store_error(&err.code, &err.message));
                    if err.code == "storage_busy" || err.code == "too_many_requests" {
                        return Err(LlmError::transient(mapped));
                    }
                    return Err(mapped);
                }
            }
        }
        Err(LlmError::Unavailable(
            "Lent AI session authentication failed.".into(),
        ))
    }

    async fn report_turn_usage(
        &self,
        turn_seq: u32,
        usage_report_token: &str,
        usage: Option<&TokenUsage>,
    ) {
        let input_tokens = usage.and_then(|u| u.input).unwrap_or(0);
        let output_tokens = usage.and_then(|u| u.output).unwrap_or(0);
        let total_tokens = usage
            .and_then(|u| u.consumed())
            .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
        let store =
            StoreClient::with_origin(&self.store_origin).with_test_key(self.test_key.clone());
        if let Ok(updated) = store
            .key_lease_report_usage(
                &self.lease_id,
                usage_report_token,
                &KeyLeaseUsageRequest {
                    turn_seq,
                    input_tokens,
                    output_tokens,
                    total_tokens,
                },
            )
            .await
        {
            let st = Some(KeyLeaseStatus::from_store_str(&updated.status));
            let _ = self.key_leases.update_borrowed_turns_and_tokens(
                &self.lease_id,
                updated.turns_used,
                st,
                Some(updated.input_tokens),
                Some(updated.output_tokens),
                Some(updated.total_tokens),
            );
        }
    }

    fn build_direct_payload(
        &self,
        lease: &BorrowedKeyLease,
        system: Option<String>,
        wire_messages: Vec<serde_json::Value>,
        tools: &[ToolSpec],
    ) -> serde_json::Value {
        if lease.provider == "anthropic" {
            let max_tokens = lease.max_output_tokens.map(|m| m.min(8192)).unwrap_or(4096);
            let mut body = json!({
                "model": self.model,
                "max_tokens": max_tokens,
                "stream": true,
                "messages": wire_messages,
            });
            if let Some(sys) = system {
                body["system"] = json!(sys);
            }
            if let Some(geo) = lease.inference_geo.as_deref() {
                body["inference_geo"] = json!(geo);
            }
            if !tools.is_empty() {
                body["tools"] = json!(tools
                    .iter()
                    .map(|t| json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    }))
                    .collect::<Vec<_>>());
            }
            return body;
        }

        let mut all_messages = Vec::with_capacity(wire_messages.len() + 1);
        if let Some(sys) = system {
            all_messages.push(json!({ "role": "system", "content": sys }));
        }
        all_messages.extend(wire_messages);
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "stream_options": { "include_usage": true },
            "messages": all_messages,
        });
        if let Some(max_out) = lease.max_output_tokens {
            body["max_tokens"] = json!(max_out);
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools
                .iter()
                .map(|t| json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                }))
                .collect::<Vec<_>>());
            body["tool_choice"] = json!("auto");
        }
        body
    }

    async fn dispatch_direct_ai_turn(
        &self,
        system: Option<String>,
        wire_messages: Vec<serde_json::Value>,
        tools: &[ToolSpec],
    ) -> Result<(reqwest::Response, u32, String), LlmError> {
        let lease = self.load_usable_lease()?;
        let share_p2p = lease.share_p2p.clone().ok_or_else(|| {
            LlmError::Unavailable("This lent AI key is missing its peer share.".into())
        })?;
        let aad = lease.aad_bytes();
        let body = self.build_direct_payload(&lease, system, wire_messages, tools);

        let (share_cloud, turn_seq, usage_report_token) = self.checkout_share().await?;
        let api_key = reconstruct_api_key(&share_p2p, &share_cloud, &lease.lease_id, &aad)
            .map_err(|e| LlmError::Unavailable(format!("Cannot unlock lent AI key: {e}")))?;
        drop(share_cloud);

        let mut req = self.direct_http.post(&lease.endpoint).json(&body);
        if lease.provider == "anthropic" {
            req = req
                .header("x-api-key", api_key.as_str())
                .header("anthropic-version", "2023-06-01");
        } else {
            req = req.bearer_auth(api_key.as_str());
        }

        let send_res = req.send().await;
        let response = match send_res {
            Ok(resp) => resp,
            Err(err) => {
                let safe = scrub_secret(&err.to_string(), api_key.as_str());
                drop(api_key);
                return Err(LlmError::transient(LlmError::Unavailable(format!(
                    "Cannot reach AI provider directly: {safe}"
                ))));
            }
        };

        let status = response.status();
        if status.is_redirection() {
            drop(api_key);
            return Err(LlmError::Unavailable(
                "AI provider returned an HTTP redirect, which lent-key security blocks.".into(),
            ));
        }
        if !status.is_success() {
            let err_text = response.text().await.unwrap_or_default();
            let safe = scrub_secret(&err_text, api_key.as_str());
            drop(api_key);
            let parsed: Option<serde_json::Value> = serde_json::from_str(&safe).ok();
            let msg = parsed
                .as_ref()
                .and_then(|v| {
                    v["error"]["message"]
                        .as_str()
                        .or_else(|| v["message"].as_str())
                })
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if safe.trim().is_empty() {
                        format!("AI provider returned HTTP {}.", status.as_u16())
                    } else {
                        safe
                    }
                });
            let err = LlmError::Unavailable(msg);
            if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                return Err(LlmError::transient(err));
            }
            return Err(err);
        }

        drop(api_key);
        Ok((response, turn_seq, usage_report_token))
    }

    fn map_tool_messages(
        &self,
        messages: Vec<ToolMessage>,
    ) -> Result<(Option<String>, Vec<serde_json::Value>), LlmError> {
        let mut system_parts = Vec::new();
        let mut wire = Vec::new();
        for msg in messages {
            match msg {
                ToolMessage::System(s) => system_parts.push(s),
                ToolMessage::User(u) => wire.push(json!({ "role": "user", "content": u })),
                ToolMessage::Assistant(a) => {
                    wire.push(json!({ "role": "assistant", "content": a }))
                }
                ToolMessage::AssistantToolCalls(calls) => {
                    let raw_calls: Vec<serde_json::Value> = calls
                        .into_iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments.to_string(),
                                }
                            })
                        })
                        .collect();
                    wire.push(json!({
                        "role": "assistant",
                        "content": serde_json::Value::Null,
                        "tool_calls": raw_calls,
                    }));
                }
                ToolMessage::ToolResult {
                    call_id,
                    name: _,
                    content,
                } => {
                    wire.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": content,
                    }));
                }
                ToolMessage::FileResult {
                    call_id,
                    name: _,
                    content,
                    file: _,
                } => {
                    if !self.allow_file_uploads {
                        return Err(LlmError::Unavailable(
                            "This lent key does not permit file attachments.".into(),
                        ));
                    }
                    wire.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": content,
                    }));
                }
            }
        }
        let system = if system_parts.is_empty() {
            None
        } else {
            Some(system_parts.join("\n\n"))
        };
        Ok((system, wire))
    }
}

#[derive(Default)]
struct OpenAiSseAssembler {
    content: String,
    calls: Vec<(String, String, String)>,
    usage: Option<serde_json::Value>,
    anthropic_blocks: Vec<(String, String, String)>,
    anthropic_text: String,
    anthropic_usage_in: Option<u64>,
    anthropic_usage_out: Option<u64>,
}

impl OpenAiSseAssembler {
    fn apply_event(&mut self, value: &serde_json::Value) -> Option<String> {
        if let Some(usage) = value.get("usage").filter(|u| u.is_object()) {
            self.usage = Some(usage.clone());
        }
        if let Some(delta) = value
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
        {
            if let Some(fragments) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                for fragment in fragments {
                    let index = fragment["index"]
                        .as_u64()
                        .map(|i| i as usize)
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
            if let Some(text) = delta["content"].as_str().filter(|s| !s.is_empty()) {
                self.content.push_str(text);
                return Some(text.to_string());
            }
            return None;
        }
        match value["type"].as_str() {
            Some("message_start") => {
                if let Some(u) = value.get("message").and_then(|m| m.get("usage")) {
                    if let Some(v) = u.get("input_tokens").and_then(serde_json::Value::as_u64) {
                        self.anthropic_usage_in = Some(v);
                    }
                }
            }
            Some("message_delta") => {
                if let Some(u) = value.get("usage") {
                    if let Some(v) = u.get("output_tokens").and_then(serde_json::Value::as_u64) {
                        self.anthropic_usage_out = Some(v);
                    }
                }
            }
            Some("content_block_start") => {
                if value["content_block"]["type"].as_str() == Some("tool_use") {
                    let id = value["content_block"]["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let name = value["content_block"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    self.anthropic_blocks.push((id, name, String::new()));
                }
            }
            Some("content_block_delta") => {
                if let Some(text) = value["delta"]["text"].as_str().filter(|s| !s.is_empty()) {
                    self.anthropic_text.push_str(text);
                    return Some(text.to_string());
                }
                if let Some(partial) = value["delta"]["partial_json"].as_str() {
                    if let Some(last) = self.anthropic_blocks.last_mut() {
                        last.2.push_str(partial);
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn take_usage(&self) -> Option<TokenUsage> {
        if let Some(u) = self.usage.as_ref() {
            return TokenUsage::from_fields(
                u,
                "prompt_tokens",
                "completion_tokens",
                Some("total_tokens"),
                None,
            )
            .or_else(|| TokenUsage::from_fields(u, "input_tokens", "output_tokens", None, None));
        }
        if self.anthropic_usage_in.is_some() || self.anthropic_usage_out.is_some() {
            let input = self.anthropic_usage_in;
            let output = self.anthropic_usage_out;
            let total = match (input, output) {
                (Some(i), Some(o)) => Some(i.saturating_add(o)),
                _ => None,
            };
            return Some(TokenUsage {
                input,
                output,
                total,
                ..TokenUsage::default()
            });
        }
        None
    }

    fn finish_tool_step(self) -> Result<ToolChatStep, LlmError> {
        let usage = self.take_usage();
        if !self.calls.is_empty() {
            let mut out = Vec::with_capacity(self.calls.len());
            for (id, name, args) in self.calls {
                let parsed: serde_json::Value =
                    serde_json::from_str(if args.trim().is_empty() { "{}" } else { &args })
                        .map_err(|e| {
                            LlmError::Protocol(format!("invalid leased tool arguments: {e}"))
                        })?;
                out.push(ToolCall {
                    id,
                    name,
                    arguments: parsed,
                    meta: None,
                });
            }
            return Ok(ToolChatStep::new(ToolChatResponse::Calls(out), usage));
        }
        if !self.anthropic_blocks.is_empty() {
            let mut out = Vec::with_capacity(self.anthropic_blocks.len());
            for (id, name, args) in self.anthropic_blocks {
                let parsed: serde_json::Value =
                    serde_json::from_str(if args.trim().is_empty() { "{}" } else { &args })
                        .map_err(|e| {
                            LlmError::Protocol(format!("invalid leased tool arguments: {e}"))
                        })?;
                out.push(ToolCall {
                    id,
                    name,
                    arguments: parsed,
                    meta: None,
                });
            }
            return Ok(ToolChatStep::new(ToolChatResponse::Calls(out), usage));
        }
        let text = if !self.content.is_empty() {
            self.content
        } else {
            self.anthropic_text
        };
        Ok(ToolChatStep::new(ToolChatResponse::Message(text), usage))
    }
}

fn parse_non_streaming_json(value: &serde_json::Value) -> Result<ToolChatStep, LlmError> {
    let usage = value.get("usage").and_then(|u| {
        TokenUsage::from_fields(
            u,
            "prompt_tokens",
            "completion_tokens",
            Some("total_tokens"),
            None,
        )
        .or_else(|| TokenUsage::from_fields(u, "input_tokens", "output_tokens", None, None))
    });
    if let Some(msg) = value
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
    {
        if let Some(raw_calls) = msg.get("tool_calls").and_then(|v| v.as_array()) {
            if !raw_calls.is_empty() {
                let mut calls = Vec::with_capacity(raw_calls.len());
                for raw in raw_calls {
                    let id = raw["id"].as_str().unwrap_or_default().to_string();
                    let name = raw["function"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    let args_str = raw["function"]["arguments"].as_str().unwrap_or("{}");
                    let arguments: serde_json::Value = serde_json::from_str(args_str)
                        .map_err(|e| LlmError::Protocol(format!("invalid tool args: {e}")))?;
                    calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                        meta: None,
                    });
                }
                return Ok(ToolChatStep::new(ToolChatResponse::Calls(calls), usage));
            }
        }
        let text = msg["content"].as_str().unwrap_or_default().to_string();
        return Ok(ToolChatStep::new(ToolChatResponse::Message(text), usage));
    }
    if let Some(blocks) = value.get("content").and_then(|c| c.as_array()) {
        let mut calls = Vec::new();
        let mut texts = Vec::new();
        for block in blocks {
            match block["type"].as_str() {
                Some("tool_use") => {
                    calls.push(ToolCall {
                        id: block["id"].as_str().unwrap_or_default().to_string(),
                        name: block["name"].as_str().unwrap_or_default().to_string(),
                        arguments: block["input"].clone(),
                        meta: None,
                    });
                }
                Some("text") => {
                    if let Some(t) = block["text"].as_str() {
                        texts.push(t.to_string());
                    }
                }
                _ => {}
            }
        }
        if !calls.is_empty() {
            return Ok(ToolChatStep::new(ToolChatResponse::Calls(calls), usage));
        }
        return Ok(ToolChatStep::new(
            ToolChatResponse::Message(texts.concat()),
            usage,
        ));
    }
    Err(LlmError::Protocol(
        "AI provider returned an unrecognized response format.".into(),
    ))
}

#[async_trait::async_trait]
impl LlmClient for LeasedLlmClient {
    fn name(&self) -> String {
        format!("lent/{}:{}", self.lease_id, self.model)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let (response, turn_seq, usage_report_token) = self
            .dispatch_direct_ai_turn(
                (!request.system.is_empty()).then_some(request.system),
                vec![json!({ "role": "user", "content": request.user })],
                &[],
            )
            .await?;
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
        if !is_sse {
            let value: serde_json::Value = response
                .json()
                .await
                .map_err(|e| LlmError::Protocol(format!("invalid leased JSON response: {e}")))?;
            let step = parse_non_streaming_json(&value)?;
            self.report_turn_usage(turn_seq, &usage_report_token, step.usage.as_ref())
                .await;
            let text = match step.response {
                ToolChatResponse::Message(t) => t,
                ToolChatResponse::Calls(_) => String::new(),
            };
            return Ok(Box::pin(futures::stream::once(async move { Ok(text) })));
        }

        let this = self.clone();
        let mut bytes = response.bytes_stream();
        Ok(Box::pin(async_stream::stream! {
            let mut buffer = Vec::new();
            let mut assembler = OpenAiSseAssembler::default();
            while let Some(chunk) = bytes.next().await {
                match chunk {
                    Ok(chunk) => buffer.extend_from_slice(&chunk),
                    Err(err) => {
                        yield Err(LlmError::transient(LlmError::Protocol(format!("cannot read AI stream: {err}"))));
                        return;
                    }
                }
                while let Some(newline) = buffer.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    let Ok(line) = std::str::from_utf8(&line) else {
                        yield Err(LlmError::Protocol("invalid UTF-8 in AI stream".into()));
                        return;
                    };
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if let Some(data) = trimmed.strip_prefix("data:").map(str::trim) {
                        if !data.is_empty() && data != "[DONE]" {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(data) {
                                if let Some(text) = assembler.apply_event(&val) {
                                    yield Ok(text);
                                }
                            }
                        }
                    }
                }
            }
            let usage = assembler.take_usage();
            this.report_turn_usage(turn_seq, &usage_report_token, usage.as_ref()).await;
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
        let (system, wire_messages) = self.map_tool_messages(messages)?;
        let (response, turn_seq, usage_report_token) = self
            .dispatch_direct_ai_turn(system, wire_messages, tools)
            .await?;

        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
        if !is_sse {
            let value: serde_json::Value = response
                .json()
                .await
                .map_err(|e| LlmError::Protocol(format!("invalid AI JSON response: {e}")))?;
            let step = parse_non_streaming_json(&value)?;
            self.report_turn_usage(turn_seq, &usage_report_token, step.usage.as_ref())
                .await;
            if let ToolChatResponse::Message(ref text) = step.response {
                if !text.is_empty() {
                    (streams.output)(text);
                }
            }
            return Ok(step);
        }

        let mut bytes = response.bytes_stream();
        let mut buffer = Vec::new();
        let mut assembler = OpenAiSseAssembler::default();
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.map_err(|err| {
                LlmError::transient(LlmError::Protocol(format!("cannot read AI stream: {err}")))
            })?;
            buffer.extend_from_slice(&chunk);
            while let Some(newline) = buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=newline).collect();
                let line = std::str::from_utf8(&line)
                    .map_err(|_| LlmError::Protocol("invalid UTF-8 in AI stream".into()))?
                    .trim_end_matches(['\r', '\n']);
                if let Some(data) = line.strip_prefix("data:").map(str::trim) {
                    if !data.is_empty() && data != "[DONE]" {
                        let val: serde_json::Value = serde_json::from_str(data)
                            .map_err(|e| LlmError::Protocol(format!("invalid AI SSE JSON: {e}")))?;
                        if val.get("error").is_some() {
                            return Err(LlmError::Unavailable(
                                val["error"]["message"]
                                    .as_str()
                                    .unwrap_or("Upstream AI error.")
                                    .to_string(),
                            ));
                        }
                        if let Some(text) = assembler.apply_event(&val) {
                            (streams.output)(&text);
                        }
                    }
                }
            }
        }
        let step = assembler.finish_tool_step()?;
        self.report_turn_usage(turn_seq, &usage_report_token, step.usage.as_ref())
            .await;
        Ok(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key_leases::{
        create_split_and_sealed_grant, unseal_grant_for_identity, BorrowedKeyLease,
    };
    use axum::{
        extract::State as AxumState,
        http::{header, HeaderMap, StatusCode as AxumStatus},
        response::IntoResponse,
        routing::post,
        Json as AxumJson, Router,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    #[tokio::test]
    async fn ut_pap_020_leased_generation_deadline() {
        // CONFORMANCE: REQ-PAP-021 / UT-PAP-020; REQ-PAP-463 / UT-PAP-1238
        // COUNTEREXAMPLE: LeasedLlmClient bypasses the shared generation deadline.
        let tmp = tempfile::tempdir().unwrap();
        let identity =
            Arc::new(NodeIdentity::load_or_generate(&tmp.path().join("id.key")).unwrap());
        let store = Arc::new(KeyLeaseStore::open(tmp.path()));
        let client = LeasedLlmClient::new(
            "AAAAAAAAAAAAAAAAAAAAAA".into(),
            "https://store.papyrusapp.net".into(),
            None,
            "openai".into(),
            "gpt-5.4".into(),
            "Alice".into(),
            false,
            identity,
            store,
        );
        crate::llm::generation_deadline_tests::assert_two_hour_stream(client.direct_http).await;
    }

    #[tokio::test]
    async fn ut_pap_1238_direct_split_key_execution_usage_and_midturn_revoke() {
        // CONFORMANCE: REQ-PAP-463 / UT-PAP-1238
        // COUNTEREXAMPLE: LeasedLlmClient calls Store /ai instead of calling the
        // LLM upstream directly with reconstructed K, fails to refresh 401 PoP
        // session, drops numeric usage reporting after mid-turn revocation, or
        // permits another turn once revoked.
        std::env::set_var("PAPYRUS_ALLOW_LOOPBACK_AI_ENDPOINT_FOR_TESTS", "1");

        let tmp = tempfile::tempdir().unwrap();
        let lender =
            NodeIdentity::load_or_generate(&tmp.path().join("lender").join("id.key")).unwrap();
        let borrower = Arc::new(
            NodeIdentity::load_or_generate(&tmp.path().join("borrower").join("id.key")).unwrap(),
        );
        let lease_id = crate::key_leases::new_lease_id().unwrap();
        let raw_api_key = "sk-direct-split-key-secret-42";

        // 1. Start mock upstream LLM server (completely separate from mock Store!).
        #[derive(Clone, Default)]
        struct UpstreamStub {
            calls: Arc<AtomicUsize>,
            saw_prompt: Arc<AtomicBool>,
            saw_bearer_key: Arc<AtomicBool>,
            pause_until_revoked: Arc<AtomicBool>,
        }
        let upstream_state = UpstreamStub::default();
        let upstream_app = Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    move |AxumState(u): AxumState<UpstreamStub>,
                          headers: HeaderMap,
                          AxumJson(body): AxumJson<serde_json::Value>| async move {
                        u.calls.fetch_add(1, Ordering::SeqCst);
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth == format!("Bearer {raw_api_key}") {
                            u.saw_bearer_key.store(true, Ordering::SeqCst);
                        }
                        if body.to_string().contains("Confidential prompt") {
                            u.saw_prompt.store(true, Ordering::SeqCst);
                        }
                        // Simulate a turn running while Store flips to revoked mid-flight.
                        u.pause_until_revoked.store(true, Ordering::SeqCst);
                        AxumJson(json!({
                            "choices": [{ "message": { "role": "assistant", "content": "Direct reply!" } }],
                            "usage": { "prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20 }
                        }))
                    },
                ),
            )
            .with_state(upstream_state.clone());
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        let up_server =
            tokio::spawn(async move { axum::serve(up_listener, upstream_app).await.unwrap() });
        let llm_endpoint = format!("http://{up_addr}/v1/chat/completions");

        // 2. Lender splits API key into Share_Cloud + borrower-sealed grant.
        let created = create_split_and_sealed_grant(
            &lender,
            &lease_id,
            "Alice",
            &borrower.fingerprint(),
            &borrower.xwing_public_key_b64u().unwrap(),
            "openai",
            &llm_endpoint,
            false,
            None,
            vec!["gpt-5.4".into()],
            3,
            false,
            false,
            None,
            now_ms() + 600_000,
            "http://127.0.0.1",
            raw_api_key,
        )
        .unwrap();
        let share_cloud_b64 = created.share_cloud_b64.to_string();
        let (_, share_p2p) = unseal_grant_for_identity(
            &created.grant_token,
            &borrower.secret_seed(),
            &borrower.fingerprint(),
            true,
        )
        .unwrap();

        // 3. Mock Store server with /challenge, /session, /checkout, /usage (NO /ai route!).
        #[derive(Clone)]
        struct StoreStub {
            sessions: Arc<AtomicUsize>,
            checkouts: Arc<AtomicUsize>,
            usage_reports: Arc<AtomicUsize>,
            ai_calls: Arc<AtomicUsize>,
            recorded_total_tokens: Arc<AtomicU64>,
            revoked: Arc<AtomicBool>,
            share_cloud_b64: String,
        }
        let store_stub = StoreStub {
            sessions: Arc::new(AtomicUsize::new(0)),
            checkouts: Arc::new(AtomicUsize::new(0)),
            usage_reports: Arc::new(AtomicUsize::new(0)),
            ai_calls: Arc::new(AtomicUsize::new(0)),
            recorded_total_tokens: Arc::new(AtomicU64::new(0)),
            revoked: Arc::new(AtomicBool::new(false)),
            share_cloud_b64,
        };
        let store_app = Router::new()
            .route(
                "/v1/key-leases/{id}/challenge",
                post(|| async {
                    AxumJson(json!({
                        "challenge_id": "BBBBBBBBBBBBBBBBBBBBBB",
                        "code": "CCCCCCCCCCCCCCCCCCCCCC",
                        "expires_ms": 9_999_999_999_999_u64,
                    }))
                }),
            )
            .route(
                "/v1/key-leases/{id}/session",
                post(|AxumState(s): AxumState<StoreStub>| async move {
                    let n = s.sessions.fetch_add(1, Ordering::SeqCst) + 1;
                    AxumJson(json!({
                        "lease_token": format!("tok-{n}"),
                        "expires_ms": 9_999_999_999_999_u64,
                        "status": "active",
                        "turns_used": 0,
                        "max_turns": 3,
                        "turns_remaining": 3,
                    }))
                }),
            )
            .route(
                "/v1/key-leases/{id}/checkout",
                post(|AxumState(s): AxumState<StoreStub>, headers: HeaderMap| async move {
                    let c = s.checkouts.fetch_add(1, Ordering::SeqCst) + 1;
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if c == 1 && auth == "Bearer tok-1" {
                        return (
                            AxumStatus::UNAUTHORIZED,
                            AxumJson(json!({ "error": "unauthorized", "message": "expired" })),
                        )
                            .into_response();
                    }
                    if s.revoked.load(Ordering::SeqCst) {
                        return (
                            AxumStatus::GONE,
                            AxumJson(json!({ "error": "lease_revoked", "message": "revoked" })),
                        )
                            .into_response();
                    }
                    // Simulate immediate post-checkout revocation while turn runs in-flight on second call, or revoke after turn 1.
                    (
                        AxumStatus::OK,
                        AxumJson(json!({
                            "lease_id": "id",
                            "turn_seq": 1,
                            "share_cloud_b64": s.share_cloud_b64,
                            "usage_report_token": "report-tok-1",
                            "turns_used": 1,
                            "turns_remaining": 2,
                            "max_turns": 3,
                            "status": "active",
                        })),
                    )
                        .into_response()
                }),
            )
            .route(
                "/v1/key-leases/{id}/usage",
                post(
                    |AxumState(s): AxumState<StoreStub>,
                     headers: HeaderMap,
                     AxumJson(body): AxumJson<serde_json::Value>| async move {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        assert_eq!(auth, "Bearer report-tok-1");
                        assert!(body.get("prompt").is_none());
                        s.usage_reports.fetch_add(1, Ordering::SeqCst);
                        let tot = body["total_tokens"].as_u64().unwrap_or(0);
                        s.recorded_total_tokens.fetch_add(tot, Ordering::SeqCst);
                        AxumJson(json!({
                            "ok": true,
                            "idempotent": false,
                            "lease_id": "id",
                            "turn_seq": body["turn_seq"].as_u64().unwrap_or(1),
                            "turns_used": 1,
                            "input_tokens": body["input_tokens"].as_u64().unwrap_or(0),
                            "output_tokens": body["output_tokens"].as_u64().unwrap_or(0),
                            "total_tokens": s.recorded_total_tokens.load(Ordering::SeqCst),
                            "status": if s.revoked.load(Ordering::SeqCst) { "revoked" } else { "active" },
                        }))
                    },
                ),
            )
            .route(
                "/v1/key-leases/{id}/ai",
                post(|AxumState(s): AxumState<StoreStub>| async move {
                    s.ai_calls.fetch_add(1, Ordering::SeqCst);
                    (
                        AxumStatus::NOT_FOUND,
                        AxumJson(json!({ "error": "not_found" })),
                    )
                }),
            )
            .with_state(store_stub.clone());

        let store_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let store_addr = store_listener.local_addr().unwrap();
        let store_server =
            tokio::spawn(async move { axum::serve(store_listener, store_app).await.unwrap() });
        let store_origin = format!("http://{store_addr}");

        let store = Arc::new(KeyLeaseStore::open(tmp.path()));
        store
            .upsert_borrowed(BorrowedKeyLease {
                lease_id: lease_id.clone(),
                lender_fingerprint: lender.fingerprint(),
                lender_name: "Alice".into(),
                borrower_fingerprint: borrower.fingerprint(),
                provider: "openai".into(),
                endpoint: llm_endpoint,
                endpoint_host: "127.0.0.1".into(),
                custom_endpoint: false,
                inference_geo: None,
                allowed_models: vec!["gpt-5.4".into()],
                max_turns: 3,
                turns_used: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                allow_web_search: false,
                allow_file_uploads: false,
                max_output_tokens: None,
                status: KeyLeaseStatus::Active,
                accepted_at_ms: now_ms(),
                expires_ms: now_ms() + 600_000,
                store_origin: store_origin.clone(),
                disclosure_acknowledged: true,
                share_p2p: Some(share_p2p),
                received_via_p2p: true,
            })
            .unwrap();

        let client = LeasedLlmClient::new(
            lease_id.clone(),
            store_origin,
            None,
            "openai".into(),
            "gpt-5.4".into(),
            "Alice".into(),
            false,
            borrower,
            store.clone(),
        );

        // Execute direct turn (includes 401 PoP refresh).
        let step = client
            .chat_tools(vec![ToolMessage::User("Confidential prompt".into())], &[])
            .await
            .expect("direct split-key turn");
        match step.response {
            ToolChatResponse::Message(t) => assert_eq!(t, "Direct reply!"),
            _ => panic!("expected message"),
        }
        assert_eq!(store_stub.sessions.load(Ordering::SeqCst), 2);
        assert_eq!(store_stub.ai_calls.load(Ordering::SeqCst), 0);
        assert_eq!(store_stub.usage_reports.load(Ordering::SeqCst), 1);
        assert_eq!(store_stub.recorded_total_tokens.load(Ordering::SeqCst), 20);
        assert_eq!(upstream_state.calls.load(Ordering::SeqCst), 1);
        assert!(upstream_state.saw_bearer_key.load(Ordering::SeqCst));
        assert!(upstream_state.saw_prompt.load(Ordering::SeqCst));

        let after_one = store.get_borrowed(&lease_id).unwrap().unwrap();
        assert_eq!(after_one.turns_used, 1);
        assert_eq!(after_one.total_tokens, 20);
        assert_eq!(after_one.status, KeyLeaseStatus::Active);

        // Lender revokes -> next turn fails closed (410 lease_revoked) & wipes local Share_P2P!
        store_stub.revoked.store(true, Ordering::SeqCst);
        let err = client
            .chat_tools(vec![ToolMessage::User("again".into())], &[])
            .await
            .expect_err("revoked");
        assert!(err.to_string().contains("revoked"));
        let after_revoke = store.get_borrowed(&lease_id).unwrap().unwrap();
        assert_eq!(after_revoke.status, KeyLeaseStatus::Revoked);
        assert!(after_revoke.share_p2p.is_none());

        up_server.abort();
        store_server.abort();
    }

    #[tokio::test]
    async fn ut_pap_1238_leased_llm_client_sends_anthropic_inference_geo_direct() {
        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1238
        // COUNTEREXAMPLE: a US-pinned Anthropic lease omits `"inference_geo": "us"`
        // from the direct `/v1/messages` request payload.
        std::env::set_var("PAPYRUS_ALLOW_LOOPBACK_AI_ENDPOINT_FOR_TESTS", "1");

        let tmp = tempfile::tempdir().unwrap();
        let lender =
            NodeIdentity::load_or_generate(&tmp.path().join("lender").join("identity.key"))
                .unwrap();
        let borrower = Arc::new(
            NodeIdentity::load_or_generate(&tmp.path().join("borrower").join("identity.key"))
                .unwrap(),
        );
        let lease_id = crate::key_leases::new_lease_id().unwrap();
        let raw_api_key = "sk-ant-split-geo-key";

        #[derive(Clone, Default)]
        struct GeoUpstream {
            saw_geo: Arc<AtomicBool>,
        }
        let upstream_state = GeoUpstream::default();
        let upstream_app = Router::new()
            .route(
                "/v1/messages",
                post(
                    |AxumState(s): AxumState<GeoUpstream>, body: String| async move {
                        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
                        if parsed.get("inference_geo").and_then(|v| v.as_str()) == Some("us") {
                            s.saw_geo.store(true, Ordering::SeqCst);
                        }
                        let sse = concat!(
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"US Anthropic reply\"}}\n\n",
                            "event: message_delta\n",
                            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":4}}\n\n",
                            "event: message_stop\n",
                            "data: {\"type\":\"message_stop\"}\n\n",
                        );
                        (
                            AxumStatus::OK,
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            sse.to_string(),
                        )
                            .into_response()
                    },
                ),
            )
            .with_state(upstream_state.clone());
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        let up_server =
            tokio::spawn(async move { axum::serve(up_listener, upstream_app).await.unwrap() });
        let llm_endpoint = format!("http://{up_addr}/v1/messages");

        let created = create_split_and_sealed_grant(
            &lender,
            &lease_id,
            "Alice",
            &borrower.fingerprint(),
            &borrower.xwing_public_key_b64u().unwrap(),
            "anthropic",
            &llm_endpoint,
            false,
            Some("us".to_string()),
            vec!["claude-sonnet-4-6".into()],
            2,
            false,
            false,
            None,
            now_ms() + 600_000,
            "http://127.0.0.1",
            raw_api_key,
        )
        .unwrap();
        let share_cloud_b64 = created.share_cloud_b64.to_string();
        let (_, share_p2p) = unseal_grant_for_identity(
            &created.grant_token,
            &borrower.secret_seed(),
            &borrower.fingerprint(),
            true,
        )
        .unwrap();

        #[derive(Clone)]
        struct GeoStoreStub {
            share_cloud_b64: String,
        }
        let store_stub = GeoStoreStub { share_cloud_b64 };
        let store_app = Router::new()
            .route(
                "/v1/key-leases/{id}/challenge",
                post(|| async {
                    AxumJson(json!({
                        "challenge_id": "BBBBBBBBBBBBBBBBBBBBBB",
                        "code": "CCCCCCCCCCCCCCCCCCCCCC",
                        "expires_ms": 9_999_999_999_999_u64,
                    }))
                }),
            )
            .route(
                "/v1/key-leases/{id}/session",
                post(|| async {
                    AxumJson(json!({
                        "lease_token": "tok-geo",
                        "expires_ms": 9_999_999_999_999_u64,
                        "status": "active",
                        "turns_used": 0,
                        "max_turns": 2,
                        "turns_remaining": 2,
                    }))
                }),
            )
            .route(
                "/v1/key-leases/{id}/checkout",
                post(|AxumState(s): AxumState<GeoStoreStub>| async move {
                    AxumJson(json!({
                        "lease_id": "id",
                        "turn_seq": 1,
                        "share_cloud_b64": s.share_cloud_b64,
                        "usage_report_token": "report-tok-geo",
                        "turns_used": 1,
                        "turns_remaining": 1,
                        "max_turns": 2,
                        "status": "active",
                    }))
                }),
            )
            .route(
                "/v1/key-leases/{id}/usage",
                post(|| async {
                    AxumJson(json!({
                        "ok": true,
                        "idempotent": false,
                        "lease_id": "id",
                        "turn_seq": 1,
                        "turns_used": 1,
                        "input_tokens": 0,
                        "output_tokens": 4,
                        "total_tokens": 4,
                        "status": "active",
                    }))
                }),
            )
            .with_state(store_stub);
        let store_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let store_addr = store_listener.local_addr().unwrap();
        let store_server =
            tokio::spawn(async move { axum::serve(store_listener, store_app).await.unwrap() });
        let store_origin = format!("http://{store_addr}");

        let store = Arc::new(KeyLeaseStore::open(tmp.path()));
        store
            .upsert_borrowed(BorrowedKeyLease {
                lease_id: lease_id.clone(),
                lender_fingerprint: lender.fingerprint(),
                lender_name: "Alice".into(),
                borrower_fingerprint: borrower.fingerprint(),
                provider: "anthropic".into(),
                endpoint: llm_endpoint,
                endpoint_host: "127.0.0.1".into(),
                custom_endpoint: false,
                inference_geo: Some("us".to_string()),
                allowed_models: vec!["claude-sonnet-4-6".into()],
                max_turns: 2,
                turns_used: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                allow_web_search: false,
                allow_file_uploads: false,
                max_output_tokens: None,
                status: KeyLeaseStatus::Active,
                accepted_at_ms: now_ms(),
                expires_ms: now_ms() + 600_000,
                store_origin: store_origin.clone(),
                disclosure_acknowledged: true,
                share_p2p: Some(share_p2p),
                received_via_p2p: true,
            })
            .unwrap();

        let client = LeasedLlmClient::new(
            lease_id,
            store_origin,
            None,
            "anthropic".into(),
            "claude-sonnet-4-6".into(),
            "Alice".into(),
            false,
            borrower,
            store,
        );
        let step = client
            .chat_tools(vec![ToolMessage::User("Hello US Anthropic".into())], &[])
            .await
            .expect("anthropic geo leased turn");
        match step.response {
            ToolChatResponse::Message(t) => assert_eq!(t, "US Anthropic reply"),
            _ => panic!("expected message"),
        }
        assert!(upstream_state.saw_geo.load(Ordering::SeqCst));

        up_server.abort();
        store_server.abort();
    }
}
