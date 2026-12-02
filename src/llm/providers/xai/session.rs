//! Private, document-bound xAI execution (DET-PAP-269/270/271).

use super::{
    cleanup,
    context::{self, protocol, Cleanup, Context, Scope},
    journal::Journal,
    map_messages, parse_response, parse_usage, LlmError, ToolChatResponse, ToolChatStep,
    ToolMessage, ToolSpec, ToolStreamSinks, XaiClient,
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
};

pub struct Session {
    pub journal: Journal,
    epoch: AtomicU64,
    covered: Mutex<usize>,
    finished: AtomicBool,
    maintenance: Mutex<Vec<Option<super::TokenUsage>>>,
    flight: Mutex<Option<(usize, bool)>>,
    owner: XaiClient,
}

pub(super) fn document_path(scope: crate::llm::ConversationScope<'_>) -> std::path::PathBuf {
    scope
        .profile_dir
        .join("grok-context")
        .join(format!("{}.json", scope.document_id))
}

pub(super) struct TurnLease {
    _credential: tokio::sync::OwnedRwLockReadGuard<()>,
    _document: tokio::sync::OwnedMutexGuard<()>,
}

impl crate::llm::ConversationLease for TurnLease {}

pub(super) async fn turn_lease(path: &Path) -> TurnLease {
    use std::sync::{Arc, OnceLock, Weak};
    type Locks = Mutex<std::collections::HashMap<std::path::PathBuf, Weak<tokio::sync::Mutex<()>>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let lock = {
        let mut locks = LOCKS.get_or_init(Default::default).lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() != 0);
        let lock = locks.get(path).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(path.to_owned(), Arc::downgrade(&lock));
        lock
    };
    TurnLease {
        _credential: cleanup::lifecycle().clone().read_owned().await,
        _document: lock.lock_owned().await,
    }
}

fn canonical(history: &[ToolMessage]) -> Vec<Value> {
    map_messages(
        history
            .iter()
            .filter(|item| matches!(item, ToolMessage::User(_) | ToolMessage::Assistant(_)))
            .cloned()
            .collect(),
    )
}

fn unfinished_calls(input: &[Value]) -> bool {
    input.iter().any(|item| {
        item["type"] == "function_call"
            && !input.iter().any(|result| {
                result["type"] == "function_call_output" && result["call_id"] == item["call_id"]
            })
    })
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.owner.chaining {
            return;
        }
        let should_retire = self
            .journal
            .read()
            .ok()
            .flatten()
            .is_some_and(|state| !state.files.is_empty() || state.in_flight);
        if !should_retire || self.journal.invalidate().is_err() {
            return;
        }
        // Ownership is durable even if shutdown prevents this best-effort
        // task from running. Startup and credential removal retry the queue.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let client = self.owner.clone_client();
            let path = self.journal.path.clone();
            runtime.spawn(async move {
                let _guard = cleanup::lifecycle().write().await;
                let _ = cleanup::resume(&client, &path).await;
            });
        }
    }
}

impl Session {
    pub fn bind(
        client: &XaiClient,
        path: &Path,
        history: &[ToolMessage],
    ) -> Result<Self, LlmError> {
        let journal = Journal::new(path);
        let history = canonical(history);
        let scope = Scope {
            endpoint: client.base_url.trim_end_matches('/').to_owned(),
            account: cleanup::account_fingerprint(&client.api_key),
            model: client.model.clone(),
        };
        let epoch = journal.edit(|saved| {
            let mut state = match saved.take() {
                Some(state) => state,
                None => Context::new(scope.clone())?,
            };
            let owns_remote = !state.responses.is_empty()
                || !state.files.is_empty()
                || !state.cleanup.is_empty()
                || state.in_flight
                || state.uncertain;
            if owns_remote
                && (state.scope.endpoint != scope.endpoint || state.scope.account != scope.account)
            {
                return Err(cleanup::pending());
            }
            let compatible_history = state.history_count <= history.len()
                && context::digest(&history[..state.history_count].to_vec())?
                    == state.history_digest;
            if state.scope != scope || !compatible_history || !state.active {
                state.invalidate()?;
                state.scope = scope;
                state.active = true;
                state.affinity = context::affinity_key()?;
                state.history_count = 0;
                state.history_digest = context::digest(&Vec::<Value>::new())?;
            }
            // Stop never re-executes tool calls against the document. Rebuild
            // their incomplete exchange from canonical visible intent instead.
            if state.in_flight || unfinished_calls(&state.input) {
                state.uncertain |= state.in_flight;
                state.in_flight = false;
                state.input.clear();
                state.head = None;
                state.context_tokens = 0;
                state.context_measured = false;
                state.compacted_tokens = None;
                state.history_count = 0;
            }
            let delta = history[state.history_count..].to_vec();
            if !delta.is_empty() {
                state.context_tokens = 0;
                state.context_measured = false;
            }
            state.input.extend(delta);
            // Locally reconstructed history is not represented by an old head.
            if history.len() != state.history_count {
                state.head = None;
            }
            state.history_count = history.len();
            state.history_digest = context::digest(&history)?;
            let epoch = state.epoch;
            *saved = Some(state);
            Ok(epoch)
        })?;
        let mut owner = client.clone_client();
        owner.session = None;
        Ok(Self {
            journal,
            epoch: AtomicU64::new(epoch),
            covered: Mutex::new(0),
            finished: AtomicBool::new(false),
            maintenance: Mutex::new(Vec::new()),
            flight: Mutex::new(None),
            owner,
        })
    }

    fn check(&self, state: &Context) -> Result<(), LlmError> {
        if !state.active || state.epoch != self.epoch.load(Ordering::SeqCst) {
            return Err(protocol("conversation was invalidated; generation stopped"));
        }
        Ok(())
    }

    pub fn begin_request(&self, remote_ownership: bool) -> Result<(), LlmError> {
        let flight = self.journal.update(|state| {
            self.check(state)?;
            state.in_flight = remote_ownership;
            Ok((state.cleanup.len(), state.uncertain))
        })?;
        *self.flight.lock().unwrap() = Some(flight);
        Ok(())
    }

    pub fn rejected_request(&self) -> Result<(), LlmError> {
        self.journal.update(|state| {
            self.check(state)?;
            state.in_flight = false;
            Ok(())
        })
    }

    /// Even a late acknowledgement must remain owned. It cannot resurrect a
    /// context invalidated during the network await, nor reach application tools.
    pub fn acknowledged(&self, client: &XaiClient, id: &str, file: bool) -> Result<(), LlmError> {
        if id.is_empty() || id.len() > 512 {
            return Err(protocol("invalid acknowledgement"));
        }
        let current = self.journal.update(|state| {
            let current = self.check(state).is_ok();
            if current {
                let ids = if file {
                    &mut state.files
                } else {
                    &mut state.responses
                };
                if (file || client.chaining) && !ids.iter().any(|owned| owned == id) {
                    ids.push(id.to_owned());
                }
                state.in_flight = false;
            } else {
                let scope = Scope {
                    endpoint: client.base_url.trim_end_matches('/').to_owned(),
                    account: cleanup::account_fingerprint(&client.api_key),
                    model: client.model.clone(),
                };
                if let Some((index, prior_uncertain)) = *self.flight.lock().unwrap() {
                    if let Some(entry) = state
                        .cleanup
                        .get_mut(index)
                        .filter(|entry| entry.scope == scope)
                    {
                        // Resolve only this flight's uncertainty, never an
                        // older unknown request that predated its submission.
                        entry.uncertain = prior_uncertain;
                        let ids = if file {
                            &mut entry.files
                        } else {
                            &mut entry.responses
                        };
                        if (file || client.chaining) && !ids.iter().any(|owned| owned == id) {
                            ids.push(id.to_owned());
                        }
                        return Ok(false);
                    }
                }
                state.cleanup.push(Cleanup {
                    scope,
                    responses: if !file && client.chaining {
                        vec![id.to_owned()]
                    } else {
                        vec![]
                    },
                    files: if file { vec![id.to_owned()] } else { vec![] },
                    attempts: 0,
                    uncertain: false,
                    last_outcome: None,
                });
            }
            Ok(current)
        })?;
        if current {
            Ok(())
        } else {
            Err(protocol("conversation invalidated before acknowledgement"))
        }
    }

    pub fn finish_history(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        if !self.finished.load(Ordering::SeqCst) {
            return Ok(());
        }
        let history = canonical(history);
        self.journal.update(|state| {
            self.check(state)?;
            state.history_count = history.len();
            state.history_digest = context::digest(&history)?;
            Ok(())
        })
    }

    pub fn maintenance_usage(&self) -> Vec<Option<super::TokenUsage>> {
        self.maintenance.lock().unwrap().clone()
    }

    async fn prepare(
        &self,
        client: &XaiClient,
        messages: Vec<ToolMessage>,
    ) -> Result<Vec<Value>, LlmError> {
        let mut input = Vec::new();
        for message in messages {
            match message {
                ToolMessage::AssistantToolCalls(_) => {} // exact output already retained
                ToolMessage::FileResult {
                    call_id,
                    content,
                    file,
                    ..
                } if !matches!(file.mime_type.as_str(), "image/jpeg" | "image/png") => {
                    let id = client.upload_file(&file).await?;
                    input.push(json!({ "type":"function_call_output", "call_id":call_id, "output":content }));
                    input.push(json!({ "role":"user", "content":[
                        {"type":"input_text", "text":format!("Papyrus approved and attached '{}'.",file.name)},
                        {"type":"input_file", "file_id":id}]}));
                }
                other => {
                    let (items, _) = client.prepare_messages(vec![other]).await?;
                    input.extend(items);
                }
            }
        }
        Ok(input)
    }

    pub async fn step(
        &self,
        client: &XaiClient,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: Option<ToolStreamSinks<'_>>,
    ) -> Result<ToolChatStep, LlmError> {
        let covered = *self.covered.lock().unwrap();
        if covered > messages.len() {
            return Err(protocol("tool prefix changed"));
        }
        let input = self.prepare(client, messages[covered..].to_vec()).await?;
        let mut source = self
            .journal
            .read()?
            .ok_or_else(|| protocol("saved context disappeared"))?;
        self.check(&source)?;
        let definitions = client.request_body(Vec::new(), Some(tools), false)["tools"].clone();
        let instructions: Vec<_> = messages
            .iter()
            .filter_map(|message| match message {
                ToolMessage::System(text) => Some(text),
                _ => None,
            })
            .collect();
        let instructions_digest = context::digest(&(&instructions, &definitions))?;
        if !source.instructions_digest.is_empty()
            && source.instructions_digest != instructions_digest
        {
            // New instructions/document/tools are authoritative; resend the
            // locally validated context rather than continuing an old head.
            source.head = None;
        }
        source.instructions_digest = instructions_digest;
        let mut telemetry = Vec::new();
        // REQ-PAP-352: maintenance is optional, never admission. New text/schema
        // bytes and unknown legacy measurements cannot force compaction.
        if !source.input.is_empty()
            && context::should_compact(
                client.context_window,
                source.context_measured,
                source.context_tokens,
            )
        {
            let expected = source.source_digest()?;
            let body = json!({"model":client.model,"input":source.input});
            let started = std::time::Instant::now();
            let maintenance_index = {
                let mut calls = self.maintenance.lock().unwrap();
                let index = calls.len();
                calls.push(None);
                index
            };
            let result = client.compact_request(&body).await;
            let usage = result.as_ref().ok().and_then(parse_usage);
            self.maintenance.lock().unwrap()[maintenance_index] = usage.clone();
            let compacted = result.and_then(|value| context::parse_compaction(&value));
            telemetry.push(super::super::ModelRequestTelemetry {
                provider: "xai".into(),
                phase: "compaction".into(),
                request_bytes: context::input_bound(&body)?,
                latency_ms: started.elapsed().as_millis() as u64,
                outcome: if compacted.is_ok() {
                    "completed"
                } else {
                    "failed"
                }
                .into(),
                usage,
            });
            // Even a failed optimization must not resume a stale authority.
            let current = self
                .journal
                .read()?
                .ok_or_else(|| protocol("saved context disappeared"))?;
            self.check(&current)?;
            if current.source_digest()? != expected {
                return Err(protocol("compaction source changed"));
            }
            if let Ok(compacted) = compacted {
                let instructions: Vec<_> = source
                    .input
                    .iter()
                    .filter(|item| item["role"] == "system")
                    .cloned()
                    .collect();
                source.replace_compacted(&expected, &compacted)?;
                source.input.extend(instructions);
                self.journal.update(|current| {
                    self.check(current)?;
                    if current.source_digest()? != expected {
                        return Err(protocol("compaction source changed"));
                    }
                    *current = source.clone();
                    Ok(())
                })?;
                self.epoch.store(source.epoch, Ordering::SeqCst);
            }
        }
        let wire = if client.chaining && source.head.is_some() {
            input.clone()
        } else {
            let mut all = source.input.clone();
            all.extend(input.clone());
            all
        };
        let mut body = client.request_body(wire, Some(tools), streams.is_some());
        body["store"] = json!(client.chaining);
        body["include"] = json!(["reasoning.encrypted_content"]);
        body["prompt_cache_key"] = json!(source.affinity);
        if client.chaining {
            if let Some(head) = &source.head {
                body["previous_response_id"] = json!(head);
            }
        }
        self.begin_request(client.chaining)?;
        let started = std::time::Instant::now();
        let value = match client.session_request(self, &body, streams).await {
            Err(LlmError::Unavailable(message)) if message == super::transport::EXPIRED_HEAD => {
                // Exactly one fresh request from the locally retained, prefix-
                // validated context. No tool execution is repeated here.
                let mut replay = source.input.clone();
                replay.extend(input.clone());
                self.journal.update(|state| {
                    self.check(state)?;
                    state.head = None;
                    state.affinity = context::affinity_key()?;
                    body["prompt_cache_key"] = json!(state.affinity);
                    Ok(())
                })?;
                body["input"] = json!(replay);
                body.as_object_mut().unwrap().remove("previous_response_id");
                self.begin_request(client.chaining)?;
                client.session_request(self, &body, streams).await?
            }
            result => result?,
        };
        let id = value["id"]
            .as_str()
            .ok_or_else(|| protocol("response has no id"))?;
        self.acknowledged(client, id, false)?;
        let output = context::private_output(&value)?;
        let response = parse_response(&value)?;
        let usage = parse_usage(&value);
        self.journal.update(|current| {
            self.check(current)?;
            current.input.extend(input);
            current.input.extend(output);
            let measured = usage.as_ref().and_then(|u| u.total);
            current.context_tokens = measured.unwrap_or(0);
            current.context_measured = measured.is_some();
            current.head = client.chaining.then(|| id.to_owned());
            current.instructions_digest = source.instructions_digest.clone();
            current.in_flight = false;
            Ok(())
        })?;
        *self.covered.lock().unwrap() = messages.len();
        self.finished.store(
            matches!(response, ToolChatResponse::Message(_)),
            Ordering::SeqCst,
        );
        telemetry.push(super::super::ModelRequestTelemetry {
            provider: "xai".into(),
            phase: "inference".into(),
            request_bytes: context::input_bound(&body)?,
            latency_ms: started.elapsed().as_millis() as u64,
            outcome: "completed".into(),
            usage: usage.clone(),
        });
        Ok(ToolChatStep::new(response, usage).with_telemetry_attempts(telemetry))
    }
}
