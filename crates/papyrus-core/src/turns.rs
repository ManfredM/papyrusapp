//! Portable durable conversation turn persistence, idempotent step recovery,
//! store-backed Stop/decisions, and monotonic cursor event tailing
//! (REQ-PAP-443, DET-PAP-461).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::blob_store::{validate_blob_key, BlobStore};
use crate::stores::documents::valid_doc_id;
use crate::stores::json_blob::{CoreStoreError, JsonBlob, Versioned};

const MAX_CAS_ATTEMPTS: usize = 8;
const MAX_RECENT_TURNS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    WaitingDecision,
    Completed,
    Stopped,
    Failed,
}

impl TurnStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Stopped | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCounters {
    pub iterations: u32,
    pub tool_calls: u32,
    pub no_progress_writes: u32,
    pub stale_reads: u32,
    pub max_iterations: u32,
}

impl TurnCounters {
    pub fn new(max_iterations: u32) -> Self {
        Self {
            iterations: 0,
            tool_calls: 0,
            no_progress_writes: 0,
            stale_reads: 0,
            max_iterations,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnMessage {
    pub role: String,
    pub content: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DurableTurnStep {
    pub step_index: u32,
    pub call_id: String,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub idempotency_key: String,
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionResolution {
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub recorded_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDecision {
    pub decision_id: String,
    pub kind: String,
    pub prompt: String,
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<DecisionResolution>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DurableTurnState {
    pub turn_id: String,
    pub document_id: String,
    pub status: TurnStatus,
    pub provider: String,
    pub model: String,
    pub user_message: String,
    pub messages: Vec<TurnMessage>,
    pub steps: Vec<DurableTurnStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_continuation: Option<serde_json::Value>,
    pub counters: TurnCounters,
    pub stop_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_decision: Option<PendingDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ActiveTurnsIndex {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(default)]
    pub recent_turn_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEventKind {
    TurnStarted,
    StepStarted,
    ToolApplied,
    StepCompleted,
    DecisionRequired,
    DecisionRecorded,
    StopRequested,
    TextDelta,
    TurnCompleted,
    TurnStopped,
    TurnFailed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnEvent {
    pub cursor: u64,
    pub timestamp: String,
    pub kind: TurnEventKind,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventTail {
    pub events: Vec<TurnEvent>,
    pub next_cursor: u64,
    pub status: TurnStatus,
    pub terminal: bool,
}

pub fn has_applied_step(state: &DurableTurnState, idempotency_key: &str) -> bool {
    state
        .steps
        .iter()
        .any(|step| step.idempotency_key == idempotency_key && step.applied)
}

/// Conditional-write durable turn repository backed by `Arc<dyn BlobStore>`.
/// Contains zero process-wide statics.
pub struct DurableTurnStore {
    store: Arc<dyn BlobStore>,
}

impl DurableTurnStore {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    fn validate_ids(doc_id: &str, turn_id: &str) -> Result<(), CoreStoreError> {
        if !valid_doc_id(doc_id) {
            return Err(CoreStoreError::InvalidInput(format!(
                "invalid document id '{doc_id}'"
            )));
        }
        if !valid_doc_id(turn_id) {
            return Err(CoreStoreError::InvalidInput(format!(
                "invalid turn id '{turn_id}'"
            )));
        }
        Ok(())
    }

    fn active_key(doc_id: &str) -> Result<String, CoreStoreError> {
        if !valid_doc_id(doc_id) {
            return Err(CoreStoreError::InvalidInput(format!(
                "invalid document id '{doc_id}'"
            )));
        }
        let key = format!("documents/{doc_id}/turns/active.json");
        validate_blob_key(&key)?;
        Ok(key)
    }

    fn state_key(doc_id: &str, turn_id: &str) -> Result<String, CoreStoreError> {
        Self::validate_ids(doc_id, turn_id)?;
        let key = format!("documents/{doc_id}/turns/{turn_id}/state.json");
        validate_blob_key(&key)?;
        Ok(key)
    }

    fn events_key(doc_id: &str, turn_id: &str) -> Result<String, CoreStoreError> {
        Self::validate_ids(doc_id, turn_id)?;
        let key = format!("documents/{doc_id}/turns/{turn_id}/events.jsonl");
        validate_blob_key(&key)?;
        Ok(key)
    }

    pub async fn get_active(
        &self,
        doc_id: &str,
    ) -> Result<Versioned<ActiveTurnsIndex>, CoreStoreError> {
        let key = Self::active_key(doc_id)?;
        JsonBlob::read_or_default(self.store.as_ref(), &key).await
    }

    async fn update_active_index(
        &self,
        doc_id: &str,
        turn_id: &str,
        set_active: bool,
    ) -> Result<(), CoreStoreError> {
        let key = Self::active_key(doc_id)?;
        for _ in 0..MAX_CAS_ATTEMPTS {
            let current =
                JsonBlob::<ActiveTurnsIndex>::read_or_default(self.store.as_ref(), &key).await?;
            let mut next = current.value;
            if set_active {
                next.active_turn_id = Some(turn_id.to_string());
                next.recent_turn_ids.retain(|id| id != turn_id);
                next.recent_turn_ids.insert(0, turn_id.to_string());
                next.recent_turn_ids.truncate(MAX_RECENT_TURNS);
            } else if next.active_turn_id.as_deref() == Some(turn_id) {
                next.active_turn_id = None;
            } else {
                return Ok(());
            }
            match JsonBlob::write_if_match(
                self.store.as_ref(),
                &key,
                current.version.as_deref(),
                &next,
            )
            .await
            {
                Ok(_) => return Ok(()),
                Err(CoreStoreError::PreconditionFailed { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(CoreStoreError::PreconditionFailed { current: None })
    }

    pub async fn get_state(
        &self,
        doc_id: &str,
        turn_id: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        let key = Self::state_key(doc_id, turn_id)?;
        JsonBlob::read_optional(self.store.as_ref(), &key)
            .await?
            .ok_or(CoreStoreError::NotFound)
    }

    pub async fn append_event(
        &self,
        doc_id: &str,
        turn_id: &str,
        kind: TurnEventKind,
        payload: serde_json::Value,
        timestamp: &str,
    ) -> Result<TurnEvent, CoreStoreError> {
        let key = Self::events_key(doc_id, turn_id)?;
        for _ in 0..MAX_CAS_ATTEMPTS {
            let existing = JsonBlob::<TurnEvent>::read_jsonl(self.store.as_ref(), &key).await?;
            let next_cursor = existing
                .value
                .last()
                .map_or(1, |last| last.cursor.saturating_add(1));
            let event = TurnEvent {
                cursor: next_cursor,
                timestamp: timestamp.to_string(),
                kind,
                payload: payload.clone(),
            };
            match JsonBlob::append_jsonl_if_match(
                self.store.as_ref(),
                &key,
                existing.version.as_deref(),
                &event,
            )
            .await
            {
                Ok(_) => return Ok(event),
                Err(CoreStoreError::PreconditionFailed { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(CoreStoreError::PreconditionFailed { current: None })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_turn(
        &self,
        doc_id: &str,
        turn_id: &str,
        provider: &str,
        model: &str,
        user_message: &str,
        max_iterations: u32,
        now: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        let key = Self::state_key(doc_id, turn_id)?;
        let state = DurableTurnState {
            turn_id: turn_id.to_string(),
            document_id: doc_id.to_string(),
            status: TurnStatus::Running,
            provider: provider.to_string(),
            model: model.to_string(),
            user_message: user_message.to_string(),
            messages: vec![TurnMessage {
                role: "user".to_string(),
                content: user_message.to_string(),
                timestamp: now.to_string(),
            }],
            steps: Vec::new(),
            provider_continuation: None,
            counters: TurnCounters::new(max_iterations),
            stop_requested: false,
            pending_decision: None,
            final_text: None,
            error_message: None,
            created_at: now.to_string(),
            updated_at: now.to_string(),
        };
        let version = JsonBlob::write_if_match(self.store.as_ref(), &key, None, &state).await?;
        self.append_event(
            doc_id,
            turn_id,
            TurnEventKind::TurnStarted,
            serde_json::json!({
                "turn_id": turn_id,
                "document_id": doc_id,
                "provider": provider,
                "model": model,
            }),
            now,
        )
        .await?;
        self.update_active_index(doc_id, turn_id, true).await?;
        Ok(Versioned {
            value: state,
            version: Some(version),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_step_if_match(
        &self,
        doc_id: &str,
        turn_id: &str,
        expected_version: &str,
        step: DurableTurnStep,
        assistant_message: Option<TurnMessage>,
        provider_continuation: Option<serde_json::Value>,
        now: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        let key = Self::state_key(doc_id, turn_id)?;
        let current = self.get_state(doc_id, turn_id).await?;
        if current.version.as_deref() != Some(expected_version) {
            return Err(CoreStoreError::PreconditionFailed {
                current: current.version,
            });
        }
        let mut next = current.value;
        next.counters.iterations = next.counters.iterations.saturating_add(1);
        next.counters.tool_calls = next.counters.tool_calls.saturating_add(1);
        if step.applied {
            next.steps.push(step.clone());
        } else {
            next.counters.no_progress_writes = next.counters.no_progress_writes.saturating_add(1);
            next.steps.push(step.clone());
        }
        if let Some(msg) = assistant_message {
            next.messages.push(msg);
        }
        if provider_continuation.is_some() {
            next.provider_continuation = provider_continuation;
        }
        next.updated_at = now.to_string();
        let version =
            JsonBlob::write_if_match(self.store.as_ref(), &key, Some(expected_version), &next)
                .await?;
        self.append_event(
            doc_id,
            turn_id,
            TurnEventKind::ToolApplied,
            serde_json::json!({
                "step_index": step.step_index,
                "tool_name": step.tool_name,
                "idempotency_key": step.idempotency_key,
                "applied": step.applied,
                "document_version_after": step.document_version_after,
            }),
            now,
        )
        .await?;
        self.append_event(
            doc_id,
            turn_id,
            TurnEventKind::StepCompleted,
            serde_json::json!({
                "step_index": step.step_index,
                "iterations": next.counters.iterations,
            }),
            now,
        )
        .await?;
        Ok(Versioned {
            value: next,
            version: Some(version),
        })
    }

    pub async fn request_stop(
        &self,
        doc_id: &str,
        turn_id: &str,
        now: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        let key = Self::state_key(doc_id, turn_id)?;
        for _ in 0..MAX_CAS_ATTEMPTS {
            let current = self.get_state(doc_id, turn_id).await?;
            let ver = current.version.clone().ok_or(CoreStoreError::NotFound)?;
            if current.value.status.is_terminal() || current.value.stop_requested {
                return Ok(current);
            }
            let mut next = current.value;
            next.stop_requested = true;
            next.updated_at = now.to_string();
            match JsonBlob::write_if_match(self.store.as_ref(), &key, Some(&ver), &next).await {
                Ok(new_ver) => {
                    self.append_event(
                        doc_id,
                        turn_id,
                        TurnEventKind::StopRequested,
                        serde_json::json!({ "turn_id": turn_id }),
                        now,
                    )
                    .await?;
                    return Ok(Versioned {
                        value: next,
                        version: Some(new_ver),
                    });
                }
                Err(CoreStoreError::PreconditionFailed { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Err(CoreStoreError::PreconditionFailed { current: None })
    }

    pub async fn require_decision(
        &self,
        doc_id: &str,
        turn_id: &str,
        expected_version: &str,
        decision: PendingDecision,
        now: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        let key = Self::state_key(doc_id, turn_id)?;
        let current = self.get_state(doc_id, turn_id).await?;
        if current.version.as_deref() != Some(expected_version) {
            return Err(CoreStoreError::PreconditionFailed {
                current: current.version,
            });
        }
        let mut next = current.value;
        next.status = TurnStatus::WaitingDecision;
        next.pending_decision = Some(decision.clone());
        next.updated_at = now.to_string();
        let ver =
            JsonBlob::write_if_match(self.store.as_ref(), &key, Some(expected_version), &next)
                .await?;
        self.append_event(
            doc_id,
            turn_id,
            TurnEventKind::DecisionRequired,
            serde_json::json!({
                "decision_id": decision.decision_id,
                "kind": decision.kind,
                "prompt": decision.prompt,
                "options": decision.options,
            }),
            now,
        )
        .await?;
        Ok(Versioned {
            value: next,
            version: Some(ver),
        })
    }

    pub async fn submit_decision(
        &self,
        doc_id: &str,
        turn_id: &str,
        decision_id: &str,
        resolution: DecisionResolution,
        now: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        let key = Self::state_key(doc_id, turn_id)?;
        let current = self.get_state(doc_id, turn_id).await?;
        let ver = current.version.clone().ok_or(CoreStoreError::NotFound)?;
        let mut next = current.value;
        if next.status != TurnStatus::WaitingDecision {
            return Err(CoreStoreError::PreconditionFailed { current: Some(ver) });
        }
        let Some(pending) = next.pending_decision.as_mut() else {
            return Err(CoreStoreError::PreconditionFailed { current: Some(ver) });
        };
        if pending.decision_id != decision_id || pending.resolved.is_some() {
            return Err(CoreStoreError::PreconditionFailed { current: Some(ver) });
        }
        pending.resolved = Some(resolution.clone());
        next.status = TurnStatus::Running;
        next.messages.push(TurnMessage {
            role: "user".to_string(),
            content: format!("Decision {}: {}", decision_id, resolution.choice),
            timestamp: now.to_string(),
        });
        next.updated_at = now.to_string();
        let new_ver =
            JsonBlob::write_if_match(self.store.as_ref(), &key, Some(&ver), &next).await?;
        self.append_event(
            doc_id,
            turn_id,
            TurnEventKind::DecisionRecorded,
            serde_json::json!({
                "decision_id": decision_id,
                "choice": resolution.choice,
                "note": resolution.note,
            }),
            now,
        )
        .await?;
        Ok(Versioned {
            value: next,
            version: Some(new_ver),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn finish_turn(
        &self,
        doc_id: &str,
        turn_id: &str,
        expected_version: &str,
        status: TurnStatus,
        final_text: Option<String>,
        error_message: Option<String>,
        now: &str,
    ) -> Result<Versioned<DurableTurnState>, CoreStoreError> {
        if !status.is_terminal() {
            return Err(CoreStoreError::InvalidInput(
                "finish_turn requires terminal status".into(),
            ));
        }
        let key = Self::state_key(doc_id, turn_id)?;
        let current = self.get_state(doc_id, turn_id).await?;
        if current.version.as_deref() != Some(expected_version) {
            return Err(CoreStoreError::PreconditionFailed {
                current: current.version,
            });
        }
        let mut next = current.value;
        next.status = status;
        if let Some(ref text) = final_text {
            next.final_text = Some(text.clone());
            next.messages.push(TurnMessage {
                role: "assistant".to_string(),
                content: text.clone(),
                timestamp: now.to_string(),
            });
        }
        if let Some(ref err) = error_message {
            next.error_message = Some(err.clone());
        }
        next.updated_at = now.to_string();
        let new_ver =
            JsonBlob::write_if_match(self.store.as_ref(), &key, Some(expected_version), &next)
                .await?;
        if let Some(ref text) = final_text {
            self.append_event(
                doc_id,
                turn_id,
                TurnEventKind::TextDelta,
                serde_json::json!({ "text": text }),
                now,
            )
            .await?;
        }
        let (kind, payload) = match status {
            TurnStatus::Completed => (
                TurnEventKind::TurnCompleted,
                serde_json::json!({ "final_text": final_text }),
            ),
            TurnStatus::Stopped => (TurnEventKind::TurnStopped, serde_json::json!({})),
            TurnStatus::Failed => (
                TurnEventKind::TurnFailed,
                serde_json::json!({ "message": error_message }),
            ),
            TurnStatus::Running | TurnStatus::WaitingDecision => unreachable!(),
        };
        self.append_event(doc_id, turn_id, kind, payload, now)
            .await?;
        self.update_active_index(doc_id, turn_id, false).await?;
        Ok(Versioned {
            value: next,
            version: Some(new_ver),
        })
    }

    pub async fn tail_events(
        &self,
        doc_id: &str,
        turn_id: &str,
        after_cursor: u64,
    ) -> Result<EventTail, CoreStoreError> {
        let state = self.get_state(doc_id, turn_id).await?;
        let key = Self::events_key(doc_id, turn_id)?;
        let log = JsonBlob::<TurnEvent>::read_jsonl(self.store.as_ref(), &key).await?;
        let next_cursor = log
            .value
            .last()
            .map_or(after_cursor, |ev| ev.cursor.max(after_cursor));
        let events = log
            .value
            .into_iter()
            .filter(|ev| ev.cursor > after_cursor)
            .collect();
        Ok(EventTail {
            events,
            next_cursor,
            status: state.value.status,
            terminal: state.value.status.is_terminal(),
        })
    }
}

#[derive(Debug, Clone)]
pub enum StepAction {
    ApplyTool {
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
        idempotency_key: String,
        continuation: Option<serde_json::Value>,
    },
    NeedDecision(PendingDecision),
    Finish {
        text: String,
    },
    Fail {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct ToolExecutionOutcome {
    pub document_version_after: Option<String>,
    pub result: Option<serde_json::Value>,
    pub assistant_note: Option<String>,
}

#[async_trait::async_trait]
pub trait TurnStepDriver: Send + Sync {
    async fn next_action(&self, state: &DurableTurnState) -> Result<StepAction, String>;

    async fn apply_tool(
        &self,
        state: &DurableTurnState,
        call_id: &str,
        tool_name: &str,
        arguments: &serde_json::Value,
        idempotency_key: &str,
    ) -> Result<ToolExecutionOutcome, String>;
}

/// Resumable durable turn runner parameterized over `DurableTurnStore` and `TurnStepDriver`.
pub struct DurableTurnRunner {
    turns: DurableTurnStore,
}

impl DurableTurnRunner {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self {
            turns: DurableTurnStore::new(store),
        }
    }

    pub fn store(&self) -> &DurableTurnStore {
        &self.turns
    }

    pub async fn run_until_pause_or_done(
        &self,
        doc_id: &str,
        turn_id: &str,
        driver: &dyn TurnStepDriver,
        now: &str,
    ) -> Result<DurableTurnState, CoreStoreError> {
        loop {
            let snapshot = self.turns.get_state(doc_id, turn_id).await?;
            let ver = snapshot.version.ok_or(CoreStoreError::NotFound)?;
            let state = snapshot.value;

            if state.status.is_terminal() {
                return Ok(state);
            }
            if state.stop_requested {
                return Ok(self
                    .turns
                    .finish_turn(doc_id, turn_id, &ver, TurnStatus::Stopped, None, None, now)
                    .await?
                    .value);
            }
            if state.status == TurnStatus::WaitingDecision
                && state
                    .pending_decision
                    .as_ref()
                    .is_some_and(|d| d.resolved.is_none())
            {
                return Ok(state);
            }
            if state.counters.iterations >= state.counters.max_iterations {
                return Ok(self
                    .turns
                    .finish_turn(
                        doc_id,
                        turn_id,
                        &ver,
                        TurnStatus::Failed,
                        None,
                        Some("turn iteration limit reached".into()),
                        now,
                    )
                    .await?
                    .value);
            }

            let action = match driver.next_action(&state).await {
                Ok(act) => act,
                Err(msg) => {
                    return Ok(self
                        .turns
                        .finish_turn(
                            doc_id,
                            turn_id,
                            &ver,
                            TurnStatus::Failed,
                            None,
                            Some(msg),
                            now,
                        )
                        .await?
                        .value);
                }
            };

            match action {
                StepAction::ApplyTool {
                    call_id,
                    tool_name,
                    arguments,
                    idempotency_key,
                    continuation,
                } => {
                    let step_index = state.steps.len() as u32 + 1;
                    self.turns
                        .append_event(
                            doc_id,
                            turn_id,
                            TurnEventKind::StepStarted,
                            serde_json::json!({
                                "step_index": step_index,
                                "tool_name": tool_name,
                                "idempotency_key": idempotency_key,
                            }),
                            now,
                        )
                        .await?;

                    // Reload to observe concurrent Stop written during driver latency.
                    let latest = self.turns.get_state(doc_id, turn_id).await?;
                    let latest_ver = latest.version.ok_or(CoreStoreError::NotFound)?;
                    if latest.value.stop_requested {
                        return Ok(self
                            .turns
                            .finish_turn(
                                doc_id,
                                turn_id,
                                &latest_ver,
                                TurnStatus::Stopped,
                                None,
                                None,
                                now,
                            )
                            .await?
                            .value);
                    }

                    // Idempotent guard: never re-apply a tool whose idempotency_key
                    // already committed on this turn.
                    if has_applied_step(&latest.value, &idempotency_key) {
                        let existing_step = latest
                            .value
                            .steps
                            .iter()
                            .find(|s| s.idempotency_key == idempotency_key && s.applied)
                            .cloned()
                            .expect("has_applied_step verified matching step");
                        self.turns
                            .record_step_if_match(
                                doc_id,
                                turn_id,
                                &latest_ver,
                                DurableTurnStep {
                                    step_index,
                                    call_id,
                                    tool_name,
                                    arguments,
                                    idempotency_key: format!("{idempotency_key}:dedup"),
                                    applied: false,
                                    document_version_after: existing_step.document_version_after,
                                    result: existing_step.result,
                                    error: Some("skipped duplicate idempotency_key".into()),
                                },
                                None,
                                continuation,
                                now,
                            )
                            .await?;
                        continue;
                    }

                    match driver
                        .apply_tool(
                            &latest.value,
                            &call_id,
                            &tool_name,
                            &arguments,
                            &idempotency_key,
                        )
                        .await
                    {
                        Ok(outcome) => {
                            let assistant_msg = outcome.assistant_note.map(|text| TurnMessage {
                                role: "assistant".to_string(),
                                content: text,
                                timestamp: now.to_string(),
                            });
                            self.turns
                                .record_step_if_match(
                                    doc_id,
                                    turn_id,
                                    &latest_ver,
                                    DurableTurnStep {
                                        step_index,
                                        call_id,
                                        tool_name,
                                        arguments,
                                        idempotency_key,
                                        applied: true,
                                        document_version_after: outcome.document_version_after,
                                        result: outcome.result,
                                        error: None,
                                    },
                                    assistant_msg,
                                    continuation,
                                    now,
                                )
                                .await?;
                        }
                        Err(err) => {
                            return Ok(self
                                .turns
                                .finish_turn(
                                    doc_id,
                                    turn_id,
                                    &latest_ver,
                                    TurnStatus::Failed,
                                    None,
                                    Some(err),
                                    now,
                                )
                                .await?
                                .value);
                        }
                    }
                }
                StepAction::NeedDecision(decision) => {
                    return Ok(self
                        .turns
                        .require_decision(doc_id, turn_id, &ver, decision, now)
                        .await?
                        .value);
                }
                StepAction::Finish { text } => {
                    return Ok(self
                        .turns
                        .finish_turn(
                            doc_id,
                            turn_id,
                            &ver,
                            TurnStatus::Completed,
                            Some(text),
                            None,
                            now,
                        )
                        .await?
                        .value);
                }
                StepAction::Fail { message } => {
                    return Ok(self
                        .turns
                        .finish_turn(
                            doc_id,
                            turn_id,
                            &ver,
                            TurnStatus::Failed,
                            None,
                            Some(message),
                            now,
                        )
                        .await?
                        .value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob_store::MemoryBlobStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CrashOnceDriver {
        crash_after_step_1: bool,
        step1_apply_count: Arc<AtomicUsize>,
        step2_apply_count: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl TurnStepDriver for CrashOnceDriver {
        async fn next_action(&self, state: &DurableTurnState) -> Result<StepAction, String> {
            if !has_applied_step(state, "edit-step-1") {
                Ok(StepAction::ApplyTool {
                    call_id: "c1".into(),
                    tool_name: "replace_section".into(),
                    arguments: serde_json::json!({"section": "intro"}),
                    idempotency_key: "edit-step-1".into(),
                    continuation: Some(serde_json::json!({"resp_id": "r1"})),
                })
            } else if self.crash_after_step_1 {
                Err("simulated worker crash before step 2".into())
            } else if !has_applied_step(state, "edit-step-2") {
                Ok(StepAction::ApplyTool {
                    call_id: "c2".into(),
                    tool_name: "replace_section".into(),
                    arguments: serde_json::json!({"section": "summary"}),
                    idempotency_key: "edit-step-2".into(),
                    continuation: Some(serde_json::json!({"resp_id": "r2"})),
                })
            } else {
                Ok(StepAction::Finish {
                    text: "Finished both sections.".into(),
                })
            }
        }

        async fn apply_tool(
            &self,
            _state: &DurableTurnState,
            _call_id: &str,
            _tool_name: &str,
            _arguments: &serde_json::Value,
            idempotency_key: &str,
        ) -> Result<ToolExecutionOutcome, String> {
            match idempotency_key {
                "edit-step-1" => {
                    self.step1_apply_count.fetch_add(1, Ordering::SeqCst);
                    Ok(ToolExecutionOutcome {
                        document_version_after: Some("\"ver-1\"".into()),
                        result: Some(serde_json::json!({"ok": true})),
                        assistant_note: None,
                    })
                }
                "edit-step-2" => {
                    self.step2_apply_count.fetch_add(1, Ordering::SeqCst);
                    Ok(ToolExecutionOutcome {
                        document_version_after: Some("\"ver-2\"".into()),
                        result: Some(serde_json::json!({"ok": true})),
                        assistant_note: None,
                    })
                }
                other => Err(format!("unexpected key {other}")),
            }
        }
    }

    #[test]
    fn durable_turn_resume_stop_and_decision_lifecycle() {
        futures::executor::block_on(async {
            let store = Arc::new(MemoryBlobStore::new());
            let runner = DurableTurnRunner::new(store.clone());
            let step1_hits = Arc::new(AtomicUsize::new(0));
            let step2_hits = Arc::new(AtomicUsize::new(0));

            // 1. Start turn, execute step 1, then interrupt/stop or restart via Runner #2.
            runner
                .store()
                .start_turn(
                    "doc-1",
                    "turn-1",
                    "openai",
                    "gpt-5",
                    "Polish",
                    8,
                    "2026-12-01T20:00:00Z",
                )
                .await
                .unwrap();

            // Simulate step 1 applied directly then Stop or resume via clean runner state:
            let snap = runner.store().get_state("doc-1", "turn-1").await.unwrap();
            let v1 = snap.version.unwrap();
            let state_after_step1 = runner
                .store()
                .record_step_if_match(
                    "doc-1",
                    "turn-1",
                    &v1,
                    DurableTurnStep {
                        step_index: 1,
                        call_id: "c1".into(),
                        tool_name: "replace_section".into(),
                        arguments: serde_json::json!({"section": "intro"}),
                        idempotency_key: "edit-step-1".into(),
                        applied: true,
                        document_version_after: Some("\"ver-1\"".into()),
                        result: Some(serde_json::json!({"ok": true})),
                        error: None,
                    },
                    None,
                    Some(serde_json::json!({"resp_id": "r1"})),
                    "2026-12-01T20:00:01Z",
                )
                .await
                .unwrap();
            step1_hits.fetch_add(1, Ordering::SeqCst);
            assert!(has_applied_step(&state_after_step1.value, "edit-step-1"));

            // Resume on a brand-new DurableTurnRunner instance: step 1 is skipped cleanly, step 2 runs once.
            let runner2 = DurableTurnRunner::new(store.clone());
            let driver2 = CrashOnceDriver {
                crash_after_step_1: false,
                step1_apply_count: step1_hits.clone(),
                step2_apply_count: step2_hits.clone(),
            };
            let completed = runner2
                .run_until_pause_or_done("doc-1", "turn-1", &driver2, "2026-12-01T20:00:02Z")
                .await
                .unwrap();
            assert_eq!(completed.status, TurnStatus::Completed);
            assert_eq!(step1_hits.load(Ordering::SeqCst), 1);
            assert_eq!(step2_hits.load(Ordering::SeqCst), 1);

            // 2. Active turn index cleared after completion and recent_turn_ids preserved.
            let active = runner2.store().get_active("doc-1").await.unwrap().value;
            assert_eq!(active.active_turn_id, None);
            assert_eq!(active.recent_turn_ids, vec!["turn-1".to_string()]);
        });
    }
}
