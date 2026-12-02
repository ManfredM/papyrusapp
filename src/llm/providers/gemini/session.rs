//! Gemini-owned retained interaction state (REQ-PAP-273/275).

use super::GeminiClient;
use crate::llm::{ConversationScope, LlmError, ToolCall, ToolMessage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

const MAX_REPLAY_BYTES: usize = 128 * 1024;
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(10);
const JOURNAL_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum DurablePhase {
    #[default]
    Ready,
    PendingTools,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct PendingCall {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Saved {
    pub version: u32,
    pub endpoint: String,
    pub account: String,
    pub model: String,
    pub history_digest: String,
    pub head: Option<String>,
    pub owned: Vec<String>,
    pub cleanup: Vec<String>,
    pub in_flight: bool,
    pub uncertain: bool,
    #[serde(default)]
    pub phase: DurablePhase,
    #[serde(default)]
    pub completed_head: Option<String>,
    #[serde(default)]
    pub pending_interaction: Option<String>,
    #[serde(default)]
    pub pending_calls: Vec<PendingCall>,
    #[serde(default)]
    pub protocol_retry_used: bool,
    #[serde(default)]
    pub unresolved_ownership: bool,
}

struct Runtime {
    head: Option<String>,
    covered: usize,
    retry_missing: bool,
    retry_protocol: bool,
    phase: DurablePhase,
    completed_head: Option<String>,
    pending_calls: Vec<PendingCall>,
    uncertain: bool,
    force_reconstruct: bool,
}

pub(super) struct Session {
    path: PathBuf,
    prefix: Vec<ToolMessage>,
    saved: Mutex<Saved>,
    runtime: Mutex<Runtime>,
}

pub(super) struct RequestPlan {
    pub messages: Vec<ToolMessage>,
    pub previous: Option<String>,
    pub covered: usize,
    pub pending_calls: Vec<PendingCall>,
}

pub(super) struct RequestGuard {
    session: Arc<Session>,
    resolved: bool,
    acknowledged: HashSet<String>,
    previous: Option<String>,
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if self.resolved {
            return;
        }
        let _ = self
            .session
            .finish_request(None, None, self.acknowledged.is_empty());
    }
}

impl RequestGuard {
    /// REQ-PAP-273 / DET-PAP-269: persist every provider-acknowledged object
    /// before the stream can next yield. Until a usable terminal event
    /// promotes it, the object is cleanup debt rather than conversation state.
    pub(super) fn acknowledge(&mut self, id: &str) -> Result<(), LlmError> {
        if self.acknowledged.contains(id) {
            return Ok(());
        }
        self.session.acknowledge_request(id)?;
        self.acknowledged.insert(id.to_string());
        Ok(())
    }

    pub(super) fn has_acknowledged(&self) -> bool {
        !self.acknowledged.is_empty()
    }

    pub(super) fn known_absent(mut self) -> Result<(), LlmError> {
        self.session.finish_request(None, None, false)?;
        self.resolved = true;
        Ok(())
    }

    pub(super) fn completed(mut self, id: String, covered: usize) -> Result<(), LlmError> {
        self.session.finish_completed_answer(id, covered)?;
        self.resolved = true;
        Ok(())
    }

    pub(super) fn pending_tools(
        mut self,
        id: String,
        covered: usize,
        calls: &[ToolCall],
    ) -> Result<(), LlmError> {
        self.session.finish_pending_tools(id, covered, calls)?;
        self.resolved = true;
        Ok(())
    }

    /// REQ-PAP-273 / DET-PAP-269: a terminal event acknowledged this remote
    /// object, but its payload cannot safely become continuation context.
    pub(super) fn known_unusable(mut self, id: String) -> Result<(), LlmError> {
        self.session.finish_known_unusable(id)?;
        self.resolved = true;
        Ok(())
    }

    /// REQ-PAP-273 / DET-PAP-269: a known call/result protocol violation.
    /// Abandon the predecessor used by this request; keep acknowledged ids
    /// as cleanup debt and restore the last completed checkpoint.
    pub(super) fn protocol_invalid(mut self, allow_retry: bool) -> Result<(), LlmError> {
        self.session
            .finish_protocol_invalid(self.previous.clone(), allow_retry)?;
        self.resolved = true;
        Ok(())
    }
}

fn push_cleanup(saved: &mut Saved, id: String) {
    if id.is_empty() {
        return;
    }
    if !saved.cleanup.iter().any(|pending| pending == &id) {
        saved.cleanup.push(id);
    }
}

pub(super) fn is_ownership_mismatch(error: &LlmError) -> bool {
    error
        .to_string()
        .contains("cleanup credential or endpoint does not own this interaction")
}

pub(super) fn document_path(scope: ConversationScope<'_>) -> PathBuf {
    scope
        .profile_dir
        .join("gemini-context")
        .join(format!("{}.json", scope.document_id))
}

fn error(value: impl std::fmt::Display) -> LlmError {
    LlmError::Protocol(format!("Gemini conversation: {value}"))
}

fn canonical(history: &[ToolMessage]) -> Result<Vec<ToolMessage>, LlmError> {
    let mut retained = Vec::new();
    let mut bytes = 2usize;
    for message in history.iter().rev() {
        let item = match message {
            ToolMessage::User(text) => ToolMessage::User(text.clone()),
            ToolMessage::Assistant(text) => ToolMessage::Assistant(text.clone()),
            _ => continue,
        };
        let wire = match &item {
            ToolMessage::User(text) => json!({"role":"user","content":text}),
            ToolMessage::Assistant(text) => json!({"role":"assistant","content":text}),
            _ => unreachable!(),
        };
        let size = serde_json::to_vec(&wire).map_err(error)?.len() + 1;
        if bytes + size > MAX_REPLAY_BYTES {
            break;
        }
        bytes += size;
        retained.push(item);
    }
    retained.reverse();
    while matches!(retained.first(), Some(ToolMessage::Assistant(_))) {
        retained.remove(0);
    }
    Ok(retained)
}

fn digest(history: &[ToolMessage]) -> Result<String, LlmError> {
    let projected: Vec<Value> = canonical(history)?
        .into_iter()
        .map(|message| match message {
            ToolMessage::User(text) => json!({"role":"user","content":text}),
            ToolMessage::Assistant(text) => json!({"role":"assistant","content":text}),
            _ => unreachable!(),
        })
        .collect();
    Ok(crate::ledger::content_hash(
        &serde_json::to_vec(&projected).map_err(error)?,
    ))
}

/// A stopped/failed turn contributes its user instruction to canonical
/// visible history while Papyrus-authored outcome notices are deliberately
/// excluded. Such a trailing unpaired user entry was never promoted into the
/// provider head and therefore must not invalidate that last completed head.
fn extends_with_unpaired_users(
    saved_digest: &str,
    history: &[ToolMessage],
) -> Result<bool, LlmError> {
    let history = canonical(history)?;
    let completed = history
        .iter()
        .rposition(|message| matches!(message, ToolMessage::Assistant(_)))
        .map_or(0, |index| index + 1);
    Ok(completed < history.len()
        && history[completed..]
            .iter()
            .all(|message| matches!(message, ToolMessage::User(_)))
        && digest(&history[..completed])? == saved_digest)
}

fn write(path: &Path, saved: &Saved) -> Result<(), LlmError> {
    let directory = path.parent().ok_or_else(|| error("missing parent"))?;
    crate::library_fs::create_dir_all(directory).map_err(error)?;
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(error)?;
    let temporary = directory.join(format!(".{}.tmp", crate::ledger::content_hash(&nonce)));
    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary)?;
        file.write_all(&serde_json::to_vec(saved)?)?;
        file.sync_all()?;
        crate::library_fs::rename(&temporary, path)?;
        crate::library_fs::sync_path(directory)
    })();
    if result.is_err() {
        let _ = crate::library_fs::remove_file(&temporary);
    }
    result.map_err(error)
}

pub(super) fn read(path: &Path) -> Result<Option<Saved>, LlmError> {
    match crate::library_fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(error),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(e)),
    }
}

impl Session {
    pub(super) fn bind(
        client: &GeminiClient,
        scope: ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Self, LlmError> {
        let path = document_path(scope);
        let history_digest = digest(history)?;
        let endpoint = client.base_url.trim_end_matches('/').to_owned();
        let account = crate::ledger::content_hash(client.api_key.as_bytes());
        let mut old = read(&path)?;
        if let Some(saved) = old.as_mut() {
            if saved.uncertain {
                saved.unresolved_ownership = true;
                if !saved.in_flight {
                    saved.uncertain = false;
                }
            }
        }
        let history_compatible = match old.as_ref() {
            Some(saved) => {
                saved.history_digest == history_digest
                    || extends_with_unpaired_users(&saved.history_digest, history)?
            }
            None => false,
        };
        let scope_compatible = old.as_ref().is_some_and(|saved| {
            saved.endpoint == endpoint
                && saved.account == account
                && saved.model == client.model
                && history_compatible
                && !saved.in_flight
        });
        // Version-1 journals have no phase proof: never treat a stored head as
        // safe for a new user message. Uncertain ownership also reconstructs.
        let proven = scope_compatible
            && old
                .as_ref()
                .is_some_and(|saved| saved.version >= JOURNAL_VERSION && !saved.uncertain);
        let mut saved = if proven {
            let mut saved = old.unwrap();
            abandon_pending(&mut saved);
            saved.history_digest = history_digest;
            saved.in_flight = false;
            saved.protocol_retry_used = false;
            saved
        } else {
            let mut cleanup = Vec::new();
            let mut uncertain = false;
            let mut unresolved_ownership = false;
            if let Some(previous) = old {
                uncertain = previous.uncertain;
                unresolved_ownership = previous.unresolved_ownership || previous.uncertain;
                cleanup.extend(previous.cleanup);
                cleanup.extend(previous.owned);
                if let Some(head) = previous.head {
                    cleanup.push(head);
                }
                if let Some(pending) = previous.pending_interaction {
                    cleanup.push(pending);
                }
            }
            let mut seen = HashSet::new();
            cleanup.retain(|id| seen.insert(id.clone()));
            Saved {
                version: JOURNAL_VERSION,
                endpoint,
                account,
                model: client.model.clone(),
                history_digest,
                head: None,
                owned: Vec::new(),
                cleanup,
                in_flight: false,
                uncertain,
                phase: DurablePhase::Ready,
                completed_head: None,
                pending_interaction: None,
                pending_calls: Vec::new(),
                protocol_retry_used: false,
                unresolved_ownership,
            }
        };
        saved.version = JOURNAL_VERSION;
        if saved.completed_head.is_none() && saved.phase == DurablePhase::Ready {
            saved.completed_head = saved.head.clone();
        }
        write(&path, &saved)?;
        Ok(Self {
            path,
            prefix: canonical(history)?,
            runtime: Mutex::new(Runtime {
                head: saved.head.clone(),
                covered: 0,
                retry_missing: false,
                retry_protocol: false,
                phase: saved.phase,
                completed_head: saved.completed_head.clone(),
                pending_calls: saved.pending_calls.clone(),
                uncertain: saved.uncertain,
                force_reconstruct: saved.protocol_retry_used,
            }),
            saved: Mutex::new(saved),
        })
    }

    pub(super) fn plan(&self, messages: &[ToolMessage]) -> RequestPlan {
        let runtime = self.runtime.lock().unwrap();
        let reconstruct = runtime.uncertain || runtime.head.is_none() || runtime.force_reconstruct;
        if reconstruct {
            // REQ-PAP-273 / DET-PAP-269: Google's stateless fallback needs the
            // canonical prefix and the whole current-turn list. The retained
            // covered cursor is for suffix chaining only and must not slice
            // this reconstruction.
            let mut input = self.prefix.clone();
            input.extend(messages.iter().cloned());
            return RequestPlan {
                messages: input,
                previous: None,
                covered: messages.len(),
                pending_calls: runtime.pending_calls.clone(),
            };
        }
        if runtime.phase == DurablePhase::PendingTools {
            // REQ-PAP-273 / DET-PAP-269: a pending-tool predecessor may receive
            // only matching results. A stray user/system/assistant suffix would
            // become a user_input between the function-call turn and its
            // function_result and is the live Gemini 400/SSE ordering error.
            return RequestPlan {
                messages: newest_result_batch(messages),
                previous: runtime.head.clone(),
                covered: messages.len(),
                pending_calls: runtime.pending_calls.clone(),
            };
        }
        let suffix = if runtime.covered <= messages.len() {
            &messages[runtime.covered..]
        } else {
            messages
        };
        RequestPlan {
            messages: suffix
                .iter()
                .filter(|message| !matches!(message, ToolMessage::AssistantToolCalls(_)))
                .cloned()
                .collect(),
            previous: runtime.head.clone(),
            covered: messages.len(),
            pending_calls: runtime.pending_calls.clone(),
        }
    }

    pub(super) fn begin(self: &Arc<Self>) -> Result<RequestGuard, LlmError> {
        let mut saved = self.saved.lock().unwrap();
        if saved.in_flight {
            return Err(error("another retained request is unresolved"));
        }
        saved.in_flight = true;
        write(&self.path, &saved)?;
        let previous = self.runtime.lock().unwrap().head.clone();
        Ok(RequestGuard {
            session: Arc::clone(self),
            resolved: false,
            acknowledged: HashSet::new(),
            previous,
        })
    }

    fn acknowledge_request(&self, id: &str) -> Result<(), LlmError> {
        if id.is_empty() {
            return Err(error("provider acknowledged an empty interaction id"));
        }
        let mut saved = self.saved.lock().unwrap();
        if !saved.in_flight {
            return Err(error(
                "provider acknowledged an interaction outside a request",
            ));
        }
        if !saved.cleanup.iter().any(|pending| pending == id)
            && !saved.owned.iter().any(|owned| owned == id)
        {
            saved.cleanup.push(id.to_string());
        }
        write(&self.path, &saved)
    }

    fn finish_request(
        &self,
        id: Option<String>,
        covered: Option<usize>,
        uncertain: bool,
    ) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        saved.in_flight = false;
        if uncertain {
            saved.unresolved_ownership = true;
        }
        saved.uncertain = false;
        if let Some(id) = id {
            saved.cleanup.retain(|pending| pending != &id);
            if !saved.owned.iter().any(|owned| owned == &id) {
                saved.owned.push(id.clone());
            }
            saved.head = Some(id.clone());
            let mut runtime = self.runtime.lock().unwrap();
            runtime.head = Some(id);
            runtime.covered = covered.unwrap_or(runtime.covered);
            runtime.uncertain = saved.uncertain;
        } else {
            let mut runtime = self.runtime.lock().unwrap();
            runtime.uncertain = saved.uncertain;
        }
        write(&self.path, &saved)
    }

    fn finish_completed_answer(&self, id: String, covered: usize) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        saved.in_flight = false;
        saved.uncertain = false;
        saved.cleanup.retain(|pending| pending != &id);
        if !saved.owned.iter().any(|owned| owned == &id) {
            saved.owned.push(id.clone());
        }
        saved.head = Some(id.clone());
        saved.completed_head = Some(id.clone());
        saved.phase = DurablePhase::Ready;
        saved.pending_interaction = None;
        saved.pending_calls.clear();
        saved.protocol_retry_used = false;
        saved.uncertain = false;
        let mut runtime = self.runtime.lock().unwrap();
        runtime.head = Some(id);
        runtime.covered = covered;
        runtime.phase = DurablePhase::Ready;
        runtime.completed_head = saved.completed_head.clone();
        runtime.pending_calls.clear();
        runtime.uncertain = false;
        runtime.retry_protocol = false;
        runtime.force_reconstruct = false;
        write(&self.path, &saved)
    }

    fn finish_pending_tools(
        &self,
        id: String,
        covered: usize,
        calls: &[ToolCall],
    ) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        saved.in_flight = false;
        saved.uncertain = false;
        saved.cleanup.retain(|pending| pending != &id);
        if !saved.owned.iter().any(|owned| owned == &id) {
            saved.owned.push(id.clone());
        }
        saved.head = Some(id.clone());
        saved.pending_interaction = Some(id.clone());
        saved.pending_calls = calls
            .iter()
            .map(|call| PendingCall {
                id: call.id.clone(),
                name: call.name.clone(),
            })
            .collect();
        saved.phase = DurablePhase::PendingTools;
        saved.uncertain = false;
        let mut runtime = self.runtime.lock().unwrap();
        runtime.head = Some(id);
        runtime.covered = covered;
        runtime.phase = DurablePhase::PendingTools;
        runtime.pending_calls = saved.pending_calls.clone();
        runtime.uncertain = false;
        runtime.force_reconstruct = saved.protocol_retry_used;
        write(&self.path, &saved)
    }

    fn finish_protocol_invalid(
        &self,
        previous: Option<String>,
        allow_retry: bool,
    ) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        saved.in_flight = false;
        saved.uncertain = false;
        if let Some(previous) = previous {
            saved.owned.retain(|owned| owned != &previous);
            if saved.completed_head.as_ref() == Some(&previous) {
                saved.completed_head = None;
            }
            if saved.pending_interaction.as_ref() == Some(&previous) {
                saved.pending_interaction = None;
                saved.pending_calls.clear();
                saved.phase = DurablePhase::Ready;
            }
            push_cleanup(&mut saved, previous);
        }
        abandon_pending(&mut saved);
        let mut runtime = self.runtime.lock().unwrap();
        runtime.covered = 0;
        runtime.phase = saved.phase;
        runtime.completed_head = saved.completed_head.clone();
        runtime.pending_calls.clear();
        runtime.uncertain = false;
        if allow_retry && !saved.protocol_retry_used {
            saved.protocol_retry_used = true;
            saved.head = None;
            runtime.head = None;
            runtime.retry_protocol = true;
            runtime.force_reconstruct = true;
        } else {
            saved.head = saved.completed_head.clone();
            runtime.head = saved.head.clone();
            runtime.force_reconstruct = false;
        }
        write(&self.path, &saved)
    }

    fn finish_known_unusable(&self, id: String) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        saved.in_flight = false;
        saved.uncertain = false;
        let pending = std::mem::take(&mut saved.cleanup);
        let owned = std::mem::take(&mut saved.owned);
        saved.cleanup.extend(owned);
        saved.cleanup.extend(pending);
        saved.cleanup.push(id);
        let mut seen = HashSet::new();
        saved.cleanup.retain(|owned| seen.insert(owned.clone()));
        saved.head = None;
        saved.completed_head = None;
        saved.pending_interaction = None;
        saved.pending_calls.clear();
        saved.phase = DurablePhase::Ready;
        saved.protocol_retry_used = false;
        saved.uncertain = false;
        let mut runtime = self.runtime.lock().unwrap();
        runtime.head = None;
        runtime.covered = 0;
        runtime.retry_missing = false;
        runtime.retry_protocol = false;
        runtime.force_reconstruct = false;
        runtime.phase = DurablePhase::Ready;
        runtime.completed_head = None;
        runtime.pending_calls.clear();
        runtime.uncertain = false;
        write(&self.path, &saved)
    }

    pub(super) fn finish(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        if !matches!(history.last(), Some(ToolMessage::Assistant(_))) {
            return Ok(());
        }
        let mut saved = self.saved.lock().unwrap();
        if saved.in_flight || saved.uncertain || saved.head.is_none() {
            return Ok(());
        }
        saved.history_digest = digest(history)?;
        write(&self.path, &saved)
    }

    pub(super) fn cleanup_pending(&self) -> bool {
        let saved = self.saved.lock().unwrap();
        saved.in_flight
            || saved.uncertain
            || saved.unresolved_ownership
            || !saved.cleanup.is_empty()
    }

    pub(super) fn expire_head(&self) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        if let Some(head) = saved.head.take() {
            saved.owned.retain(|owned| owned != &head);
            if saved.completed_head.as_ref() == Some(&head) {
                saved.completed_head = None;
            }
            if saved.pending_interaction.as_ref() == Some(&head) {
                saved.pending_interaction = None;
                saved.pending_calls.clear();
                saved.phase = DurablePhase::Ready;
            }
        }
        abandon_pending(&mut saved);
        saved.head = None;
        let mut runtime = self.runtime.lock().unwrap();
        runtime.head = None;
        runtime.covered = 0;
        runtime.retry_missing = true;
        runtime.phase = DurablePhase::Ready;
        runtime.completed_head = saved.completed_head.clone();
        runtime.pending_calls.clear();
        write(&self.path, &saved)
    }

    pub(super) fn take_missing_retry(&self) -> bool {
        let mut runtime = self.runtime.lock().unwrap();
        std::mem::take(&mut runtime.retry_missing)
    }

    pub(super) fn take_protocol_retry(&self) -> bool {
        let mut runtime = self.runtime.lock().unwrap();
        std::mem::take(&mut runtime.retry_protocol)
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Saved {
        self.saved.lock().unwrap().clone()
    }
}

fn newest_result_batch(messages: &[ToolMessage]) -> Vec<ToolMessage> {
    let start = messages
        .iter()
        .rposition(|message| matches!(message, ToolMessage::AssistantToolCalls(_)))
        .map(|index| index + 1)
        .unwrap_or_else(|| {
            messages
                .iter()
                .rposition(|message| {
                    !matches!(
                        message,
                        ToolMessage::ToolResult { .. } | ToolMessage::FileResult { .. }
                    )
                })
                .map_or(0, |index| index + 1)
        });
    messages[start.min(messages.len())..]
        .iter()
        .filter(|message| {
            matches!(
                message,
                ToolMessage::ToolResult { .. } | ToolMessage::FileResult { .. }
            )
        })
        .cloned()
        .collect()
}

fn abandon_pending(saved: &mut Saved) {
    if let Some(pending) = saved.pending_interaction.take() {
        saved.owned.retain(|owned| owned != &pending);
        push_cleanup(saved, pending);
        saved.head = saved.completed_head.clone();
    }
    saved.pending_calls.clear();
    saved.phase = DurablePhase::Ready;
}

struct TurnLease {
    _document: tokio::sync::OwnedMutexGuard<()>,
}
impl crate::llm::ConversationLease for TurnLease {}

pub(super) async fn turn_lease(
    scope: ConversationScope<'_>,
) -> Box<dyn crate::llm::ConversationLease> {
    type Locks = Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let lock = {
        let mut locks = LOCKS.get_or_init(Default::default).lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() != 0);
        let path = document_path(scope);
        let lock = locks.get(&path).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(path, Arc::downgrade(&lock));
        lock
    };
    Box::new(TurnLease {
        _document: lock.lock_owned().await,
    })
}

pub(super) fn identity(path: &Path) -> Result<Option<(String, String)>, LlmError> {
    Ok(read(path)?.map(|saved| (saved.endpoint, saved.account)))
}

async fn cleanup(client: &GeminiClient, path: &Path, release_active: bool) -> Result<(), LlmError> {
    let mut saved = match read(path)? {
        Some(saved) => saved,
        None => return Ok(()),
    };
    if saved.endpoint.trim_end_matches('/') != client.base_url.trim_end_matches('/')
        || saved.account != crate::ledger::content_hash(client.api_key.as_bytes())
    {
        return Err(error(
            "cleanup credential or endpoint does not own this interaction",
        ));
    }
    if saved.in_flight {
        return Err(error("remote interaction ownership remains unresolved"));
    }
    if release_active && (saved.uncertain || saved.unresolved_ownership) {
        return Err(error("remote interaction ownership remains unresolved"));
    }
    let mut ids = saved.cleanup.clone();
    if release_active {
        ids.extend(saved.owned.clone());
    }
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    if ids.is_empty() {
        return Ok(());
    }
    saved.cleanup = ids;
    if release_active {
        saved.owned.clear();
        saved.head = None;
    }
    write(path, &saved)?;

    let http = crate::http_client::builder()
        .connect_timeout(CLEANUP_TIMEOUT)
        .timeout(CLEANUP_TIMEOUT)
        .build()
        .map_err(error)?;
    for id in saved.cleanup.clone() {
        let mut last = None;
        for _ in 0..3 {
            match http
                .delete(format!(
                    "{}/v1beta/interactions/{id}",
                    client.base_url.trim_end_matches('/')
                ))
                .header("x-goog-api-key", &client.api_key)
                .send()
                .await
            {
                Ok(response)
                    if response.status().is_success()
                        || matches!(response.status().as_u16(), 404 | 410) =>
                {
                    last = None;
                    break;
                }
                Ok(response) => last = Some(format!("HTTP {}", response.status())),
                Err(e) => last = Some(e.to_string()),
            }
        }
        if let Some(last) = last {
            return Err(error(format!("cannot delete interaction {id}: {last}")));
        }
        saved.cleanup.retain(|owned| owned != &id);
        write(path, &saved)?;
    }
    if release_active {
        match crate::library_fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(error(e)),
        }
    } else {
        write(path, &saved)
    }
}

pub(super) async fn release(client: &GeminiClient, path: &Path) -> Result<(), LlmError> {
    cleanup(client, path, true).await
}

pub(super) async fn resume(client: &GeminiClient, path: &Path) -> Result<(), LlmError> {
    cleanup(client, path, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn client(base_url: String) -> GeminiClient {
        GeminiClient::new(
            base_url,
            "gemini-4.8-flash".into(),
            "account-a".into(),
            false,
            None,
        )
        .with_chaining(true)
    }

    #[test]
    fn ut_pap_478_gemini_resumes_native_head_without_replaying_covered_history() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: a relaunch reuploads covered history, omits the
        // previous interaction id, shares another document, or resumes an uncertain id.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-a",
        };
        let owner = client("https://gemini.example".into());
        let history = vec![
            ToolMessage::User("first".into()),
            ToolMessage::Assistant("remembered".into()),
        ];
        let session = Arc::new(Session::bind(&owner, scope, &history).unwrap());
        let first = vec![
            ToolMessage::System("tools only".into()),
            ToolMessage::User("second".into()),
        ];
        let plan = session.plan(&first);
        assert_eq!(plan.previous, None);
        assert_eq!(plan.messages.len(), 4);
        assert_eq!(plan.messages[0], ToolMessage::User("first".into()));
        assert_eq!(plan.messages[3], ToolMessage::User("second".into()));
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-1".into(),
                plan.covered,
                &[ToolCall {
                    id: "read-1".into(),
                    name: "read".into(),
                    arguments: json!({}),
                    meta: None,
                }],
            )
            .unwrap();

        let next = vec![
            ToolMessage::System("tools only".into()),
            ToolMessage::User("second".into()),
            ToolMessage::AssistantToolCalls(Vec::new()),
            ToolMessage::ToolResult {
                call_id: "read-1".into(),
                name: "read".into(),
                content: "selected".into(),
            },
        ];
        let plan = session.plan(&next);
        assert_eq!(plan.previous.as_deref(), Some("interaction-1"));
        assert_eq!(plan.messages.len(), 1);
        assert!(matches!(plan.messages[0], ToolMessage::ToolResult { .. }));
        session
            .begin()
            .unwrap()
            .completed("interaction-2".into(), plan.covered)
            .unwrap();

        let mut complete = history.clone();
        complete.extend([
            ToolMessage::User("second".into()),
            ToolMessage::Assistant("still here".into()),
        ]);
        session.finish(&complete).unwrap();
        let relaunched = Session::bind(&owner, scope, &complete).unwrap();
        let plan = relaunched.plan(&[ToolMessage::User("third".into())]);
        assert_eq!(plan.previous.as_deref(), Some("interaction-2"));
        assert_eq!(plan.messages, vec![ToolMessage::User("third".into())]);
        relaunched.expire_head().unwrap();
        assert!(relaunched.take_missing_retry());
        assert!(!relaunched.take_missing_retry());
        let recovery = relaunched.plan(&[ToolMessage::User("third".into())]);
        assert_eq!(recovery.previous, None);
        assert_eq!(recovery.messages.len(), 5);
        assert_eq!(recovery.messages[0], ToolMessage::User("first".into()));
        assert_eq!(recovery.messages[4], ToolMessage::User("third".into()));
        let recovered = read(&document_path(scope)).unwrap().unwrap();
        assert_eq!(recovered.owned, vec!["interaction-1"]);
        assert_eq!(recovered.head, None);

        let other = Session::bind(
            &owner,
            ConversationScope {
                profile_dir: root.path(),
                document_id: "document-b",
            },
            &[],
        )
        .unwrap();
        assert_eq!(other.plan(&[]).previous, None);

        let unresolved = Arc::new(
            Session::bind(
                &owner,
                ConversationScope {
                    profile_dir: root.path(),
                    document_id: "document-c",
                },
                &[],
            )
            .unwrap(),
        );
        drop(unresolved.begin().unwrap());
        let rebound = Session::bind(
            &owner,
            ConversationScope {
                profile_dir: root.path(),
                document_id: "document-c",
            },
            &[],
        )
        .expect("unresolved ownership still reconstructs a new instruction");
        let saved = rebound.snapshot();
        assert!(
            saved.unresolved_ownership,
            "ID-less drop remains unresolved_ownership"
        );
        assert!(!saved.uncertain, "ended request is not in-flight uncertain");
        assert_eq!(
            rebound
                .plan(&[ToolMessage::User("continue".into())])
                .previous,
            None,
            "an ID-less first request still has no native predecessor"
        );
    }

    #[tokio::test]
    async fn ut_pap_480_gemini_cleanup_is_durable_and_owner_scoped() {
        // CONFORMANCE: REQ-PAP-275 / UT-PAP-480
        // COUNTEREXAMPLE: startup deletes a healthy head, cleanup uses another
        // credential, or reports success while its journal remains.
        use axum::{extract::Path as AxumPath, http::HeaderMap, routing::delete, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let deletes = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&deletes);
        async fn remove(
            axum::extract::State(state): axum::extract::State<Arc<AtomicUsize>>,
            headers: HeaderMap,
            AxumPath(id): AxumPath<String>,
        ) -> axum::http::StatusCode {
            assert_eq!(headers["x-goog-api-key"], "account-a");
            assert_eq!(id, "interaction-1");
            state.fetch_add(1, Ordering::SeqCst);
            axum::http::StatusCode::NO_CONTENT
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions/{id}", delete(remove))
            .with_state(observed);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-a",
        };
        let owner = client(format!("http://{address}"));
        let session = Arc::new(Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-1".into(), 1)
            .unwrap();
        let path = document_path(scope);
        resume(&owner, &path).await.unwrap();
        assert_eq!(deletes.load(Ordering::SeqCst), 0);
        assert_eq!(
            read(&path).unwrap().unwrap().head.as_deref(),
            Some("interaction-1")
        );
        let wrong = client(format!("http://{address}"));
        let mut wrong = wrong;
        wrong.api_key = "account-b".into();
        assert!(release(&wrong, &path).await.is_err());
        assert!(path.exists());
        release(&owner, &path).await.unwrap();
        assert_eq!(deletes.load(Ordering::SeqCst), 1);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn ut_pap_480_acknowledged_stop_cleans_child_and_preserves_head() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-480
        // COUNTEREXAMPLE: Stop after interaction.created makes the whole
        // conversation uncertain, promotes the interrupted child, deletes the
        // completed parent, or prevents a retry after child cleanup.
        use axum::{extract::Path as AxumPath, routing::delete, Router};
        use std::sync::Mutex;

        async fn remove(
            axum::extract::State(deleted): axum::extract::State<Arc<Mutex<Vec<String>>>>,
            AxumPath(id): AxumPath<String>,
        ) -> axum::http::StatusCode {
            deleted.lock().unwrap().push(id);
            axum::http::StatusCode::NO_CONTENT
        }

        let deleted = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions/{id}", delete(remove))
            .with_state(Arc::clone(&deleted));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-stop-683",
        };
        let owner = client(format!("http://{address}"));
        let completed_history = vec![
            ToolMessage::User("remember".into()),
            ToolMessage::Assistant("remembered".into()),
        ];
        let session = Arc::new(Session::bind(&owner, scope, &completed_history).unwrap());
        let mut parent = session.begin().unwrap();
        parent.acknowledge("interaction-parent-683").unwrap();
        parent
            .completed("interaction-parent-683".into(), 2)
            .unwrap();

        let mut interrupted = session.begin().unwrap();
        interrupted.acknowledge("interaction-child-683").unwrap();
        drop(interrupted);

        let path = document_path(scope);
        let stopped = read(&path).unwrap().unwrap();
        assert!(!stopped.in_flight && !stopped.uncertain);
        assert_eq!(stopped.head.as_deref(), Some("interaction-parent-683"));
        assert_eq!(stopped.owned, ["interaction-parent-683"]);
        assert_eq!(stopped.cleanup, ["interaction-child-683"]);

        resume(&owner, &path).await.unwrap();
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            ["interaction-child-683"]
        );
        let mut stopped_history = completed_history;
        stopped_history.push(ToolMessage::User("stopped instruction".into()));
        let resumed = Session::bind(&owner, scope, &stopped_history).unwrap();
        assert_eq!(
            resumed.plan(&[]).previous.as_deref(),
            Some("interaction-parent-683")
        );
    }

    #[test]
    fn ut_pap_567_pending_tools_are_not_new_message_heads() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: a completed tool-call interaction becomes the next
        // new-message head.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-809",
        };
        let owner = client("https://gemini.example".into());
        let history = vec![
            ToolMessage::User("first".into()),
            ToolMessage::Assistant("remembered".into()),
        ];
        let session = Arc::new(Session::bind(&owner, scope, &history).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 2)
            .unwrap();
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls".into(),
                3,
                &[ToolCall {
                    id: "call-outline".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: None,
                }],
            )
            .unwrap();
        let saved = session.snapshot();
        assert_eq!(saved.version, 2, "version");
        assert_eq!(saved.phase, DurablePhase::PendingTools, "phase");
        assert_eq!(
            saved.completed_head.as_deref(),
            Some("interaction-complete"),
            "completed_head"
        );
        assert_eq!(
            saved.pending_interaction.as_deref(),
            Some("interaction-calls"),
            "pending_interaction"
        );
        assert_eq!(
            saved.pending_calls,
            [PendingCall {
                id: "call-outline".into(),
                name: "get_outline".into()
            }],
            "pending_calls"
        );
        assert_eq!(saved.head.as_deref(), Some("interaction-calls"), "head");
        assert!(!saved.in_flight, "in_flight");
        assert!(!saved.uncertain, "uncertain");
        assert!(!saved.unresolved_ownership, "unresolved_ownership");

        let rebound = Session::bind(
            &owner,
            scope,
            &[
                ToolMessage::User("first".into()),
                ToolMessage::Assistant("remembered".into()),
                ToolMessage::User("again".into()),
            ],
        )
        .unwrap();
        let plan = rebound.plan(&[ToolMessage::User("again".into())]);
        assert_eq!(
            plan.previous.as_deref(),
            Some("interaction-complete"),
            "a new user message continues from the completed checkpoint"
        );
        let saved = rebound.snapshot();
        assert_eq!(saved.phase, DurablePhase::Ready, "pending tools abandoned");
        assert!(
            saved.cleanup.iter().any(|id| id == "interaction-calls"),
            "failed pending branch is cleanup-owned: {:?}",
            saved.cleanup
        );
        assert_eq!(
            saved.completed_head.as_deref(),
            Some("interaction-complete")
        );
    }

    #[test]
    fn ut_pap_567_v1_pending_head_is_not_reused() {
        // CONFORMANCE: REQ-PAP-275 / UT-PAP-567
        // COUNTEREXAMPLE: a v1 pending-tool head is reused for the next user
        // message, or recovery clears uncertain/deletes the journal to unlock Send.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-v1",
        };
        let owner = client("https://gemini.example".into());
        let path = document_path(scope);
        crate::library_fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::library_fs::write(
            &path,
            serde_json::to_vec(&json!({
                "version": 1,
                "endpoint": "https://gemini.example",
                "account": crate::ledger::content_hash(b"account-a"),
                "model": "gemini-4.8-flash",
                "history_digest": digest(&[
                    ToolMessage::User("first".into()),
                    ToolMessage::Assistant("remembered".into()),
                ]).unwrap(),
                "head": "interaction-v1-pending",
                "owned": ["interaction-v1-pending"],
                "cleanup": [],
                "in_flight": false,
                "uncertain": false
            }))
            .unwrap(),
        )
        .unwrap();
        let session = Session::bind(
            &owner,
            scope,
            &[
                ToolMessage::User("first".into()),
                ToolMessage::Assistant("remembered".into()),
                ToolMessage::User("try again".into()),
            ],
        )
        .unwrap();
        let plan = session.plan(&[ToolMessage::User("try again".into())]);
        assert_eq!(
            plan.previous, None,
            "v1 heads are unproven for new messages"
        );
        assert!(plan
            .messages
            .iter()
            .any(|message| matches!(message, ToolMessage::User(text) if text == "try again")));
        let saved = session.snapshot();
        assert_eq!(saved.version, 2, "version");
        assert_eq!(saved.phase, DurablePhase::Ready, "phase");
        assert_eq!(saved.head, None, "head");
        assert_eq!(saved.completed_head, None, "completed_head");
        assert!(
            saved
                .cleanup
                .iter()
                .any(|id| id == "interaction-v1-pending"),
            "v1 ownership remains cleanup debt"
        );
        assert!(!saved.uncertain, "uncertain");
        assert!(!saved.unresolved_ownership, "unresolved_ownership");
        assert!(!saved.in_flight, "in_flight");
    }

    #[test]
    fn ut_pap_567_protocol_invalid_restores_completed_checkpoint() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: the next user message resubmits the invalid
        // function-result predecessor.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-protocol",
        };
        let owner = client("https://gemini.example".into());
        let session = Arc::new(Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 1)
            .unwrap();
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls".into(),
                2,
                &[ToolCall {
                    id: "call-outline".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: None,
                }],
            )
            .unwrap();
        session.begin().unwrap().protocol_invalid(true).unwrap();
        let saved = session.snapshot();
        assert!(!saved.in_flight, "in_flight");
        assert!(!saved.uncertain, "uncertain");
        assert_eq!(
            saved.completed_head.as_deref(),
            Some("interaction-complete"),
            "completed_head"
        );
        assert_eq!(
            saved.head, None,
            "retry reconstructs without the failed predecessor"
        );
        assert!(
            saved.cleanup.iter().any(|id| id == "interaction-calls"),
            "failed branch cleanup: {:?}",
            saved.cleanup
        );
        assert!(session.take_protocol_retry(), "one bounded retry is armed");
        assert!(!session.take_protocol_retry(), "retry is single-use");
        let retry = session.plan(&[
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "call-outline".into(),
                name: "get_outline".into(),
                arguments: json!({}),
                meta: Some(json!({"steps":[{"type":"function_call","id":"call-outline","name":"get_outline","signature":"sig"}]})),
            }]),
            ToolMessage::ToolResult {
                call_id: "call-outline".into(),
                name: "get_outline".into(),
                content: "[]".into(),
            },
        ]);
        assert_eq!(retry.previous, None);
        assert!(
            retry
                .messages
                .iter()
                .any(|message| matches!(message, ToolMessage::AssistantToolCalls(_))),
            "reconstruction keeps signed calls"
        );
        session.begin().unwrap().protocol_invalid(false).unwrap();
        let next = session.plan(&[ToolMessage::User("ok again".into())]);
        assert_eq!(next.previous.as_deref(), Some("interaction-complete"));
        assert!(next
            .messages
            .iter()
            .all(|message| !matches!(message, ToolMessage::ToolResult { .. })));
        assert!(
            !session.snapshot().unresolved_ownership,
            "protocol-invalid of a known predecessor is not ID-less debt"
        );
    }

    #[test]
    fn ut_pap_567_unresolved_ownership_survives_later_success() {
        // CONFORMANCE: REQ-PAP-275 / UT-PAP-567
        // COUNTEREXAMPLE: recovery clears unresolved_ownership or deletes the
        // journal to unlock Send after a later successful interaction.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-unresolved",
        };
        let owner = client("https://gemini.example".into());
        let session = Arc::new(Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 1)
            .unwrap();
        drop(session.begin().unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-later".into(), 2)
            .unwrap();
        let saved = session.snapshot();
        assert!(
            saved.unresolved_ownership,
            "later success must not forget the ID-less request"
        );
        assert!(!saved.uncertain, "uncertain");
        assert_eq!(saved.head.as_deref(), Some("interaction-later"));
        assert_eq!(saved.completed_head.as_deref(), Some("interaction-later"));
        assert!(document_path(scope).exists(), "journal remains");
        assert_eq!(
            session
                .plan(&[ToolMessage::User("continue".into())])
                .previous
                .as_deref(),
            Some("interaction-later"),
            "active conversation stays independent of unresolved ownership"
        );
    }

    #[test]
    fn ut_pap_568_force_reconstruct_keeps_full_turn_context() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-568
        // COUNTEREXAMPLE: the outgoing input is only the newest function_result
        // because covered sliced away the rest of the turn.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-force-reconstruct",
        };
        let owner = client("https://gemini.example".into());
        let session = Arc::new(Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls-1".into(),
                3,
                &[ToolCall {
                    id: "call-read-1".into(),
                    name: "read_element".into(),
                    arguments: json!({"id": "p1"}),
                    meta: Some(json!({"steps":[{
                        "type":"function_call",
                        "id":"call-read-1",
                        "name":"read_element",
                        "arguments":{"id":"p1"},
                        "signature":"sig-1"
                    }]})),
                }],
            )
            .unwrap();
        session.begin().unwrap().protocol_invalid(true).unwrap();
        let first = vec![
            ToolMessage::User("Turn this into pop art".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "call-read-1".into(),
                name: "read_element".into(),
                arguments: json!({"id": "p1"}),
                meta: Some(json!({"steps":[{
                    "type":"function_call",
                    "id":"call-read-1",
                    "name":"read_element",
                    "arguments":{"id":"p1"},
                    "signature":"sig-1"
                }]})),
            }]),
            ToolMessage::ToolResult {
                call_id: "call-read-1".into(),
                name: "read_element".into(),
                content: "<p>one</p>".into(),
            },
        ];
        let retry = session.plan(&first);
        assert_eq!(retry.previous, None);
        assert!(
            retry
                .messages
                .iter()
                .any(|message| matches!(message, ToolMessage::User(text) if text == "Turn this into pop art")),
            "first reconstruct keeps the user instruction: {:?}",
            retry.messages
        );
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls-2".into(),
                first.len(),
                &[ToolCall {
                    id: "call-read-2".into(),
                    name: "read_element".into(),
                    arguments: json!({"id": "p2"}),
                    meta: Some(json!({"steps":[{
                        "type":"function_call",
                        "id":"call-read-2",
                        "name":"read_element",
                        "arguments":{"id":"p2"},
                        "signature":"sig-2"
                    }]})),
                }],
            )
            .unwrap();
        let mut follow = first;
        follow.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "call-read-2".into(),
            name: "read_element".into(),
            arguments: json!({"id": "p2"}),
            meta: Some(json!({"steps":[{
                "type":"function_call",
                "id":"call-read-2",
                "name":"read_element",
                "arguments":{"id":"p2"},
                "signature":"sig-2"
            }]})),
        }]));
        follow.push(ToolMessage::ToolResult {
            call_id: "call-read-2".into(),
            name: "read_element".into(),
            content: "<p>two</p>".into(),
        });
        let later = session.plan(&follow);
        assert_eq!(
            later.previous, None,
            "later pending-tool round stays reconstructed"
        );
        assert!(
            later
                .messages
                .iter()
                .any(|message| matches!(message, ToolMessage::User(text) if text == "Turn this into pop art")),
            "original instruction must remain: {:?}",
            later.messages
        );
        assert!(
            later.messages.iter().any(|message| matches!(
                message,
                ToolMessage::ToolResult { content, .. } if content == "<p>one</p>"
            )),
            "prior result content must remain: {:?}",
            later.messages
        );
        assert!(
            later.messages.iter().any(|message| matches!(
                message,
                ToolMessage::ToolResult { content, .. } if content == "<p>two</p>"
            )),
            "newest result batch must remain: {:?}",
            later.messages
        );
        assert!(
            later
                .messages
                .iter()
                .filter(|message| matches!(message, ToolMessage::AssistantToolCalls(_)))
                .count()
                >= 2,
            "signed calls from the whole turn must remain: {:?}",
            later.messages
        );
    }

    #[tokio::test]
    async fn ut_pap_568_legacy_uncertain_migrates_into_unresolved_ownership() {
        // CONFORMANCE: REQ-PAP-275 / UT-PAP-568
        // COUNTEREXAMPLE: upgrading an old uncertain journal then completing an
        // answer leaves both uncertain and unresolved_ownership false.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-legacy-uncertain",
        };
        let owner = client("https://gemini.example".into());
        let path = document_path(scope);
        crate::library_fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::library_fs::write(
            &path,
            serde_json::to_vec(&json!({
                "version": 2,
                "endpoint": "https://gemini.example",
                "account": crate::ledger::content_hash(b"account-a"),
                "model": "gemini-4.8-flash",
                "history_digest": digest(&[]).unwrap(),
                "head": "interaction-complete",
                "owned": ["interaction-complete"],
                "cleanup": [],
                "in_flight": false,
                "uncertain": true,
                "phase": "ready",
                "completed_head": "interaction-complete",
                "pending_interaction": null,
                "pending_calls": [],
                "protocol_retry_used": false
            }))
            .unwrap(),
        )
        .unwrap();
        let session = Arc::new(Session::bind(&owner, scope, &[]).unwrap());
        let after_bind = session.snapshot();
        assert!(
            after_bind.unresolved_ownership,
            "legacy uncertain becomes independent debt"
        );
        session
            .begin()
            .unwrap()
            .completed("interaction-later".into(), 1)
            .unwrap();
        let after_success = session.snapshot();
        assert!(
            after_success.unresolved_ownership,
            "later success must not drop migrated debt"
        );
        assert!(!after_success.uncertain, "in-flight uncertain stays clear");
        let rebound = Session::bind(&owner, scope, &[ToolMessage::User("later".into())]).unwrap();
        let saved = rebound.snapshot();
        assert!(saved.unresolved_ownership, "rebind keeps the debt");
        assert!(path.exists(), "journal remains");
        let blocked = release(&owner, &path).await;
        assert!(
            blocked.is_err(),
            "destructive cleanup stays blocked: {blocked:?}"
        );
        assert!(path.exists(), "release must not delete the journal");
    }

    #[test]
    fn ut_pap_567_pending_read_element_results_ignore_leaked_user_turns() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: a user_input is serialized before the read_element
        // function_result while previous_interaction_id still names the
        // function-call turn — the live Gemini SSE error in issue #809.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-read-element",
        };
        let owner = client("https://gemini.example".into());
        let session = Arc::new(Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-read-calls".into(),
                2,
                &[ToolCall {
                    id: "call-read".into(),
                    name: "read_element".into(),
                    arguments: json!({"id": "p1"}),
                    meta: None,
                }],
            )
            .unwrap();
        let plan = session.plan(&[
            ToolMessage::System("tools only".into()),
            ToolMessage::User("Turn this into really cool pop art".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "call-read".into(),
                name: "read_element".into(),
                arguments: json!({"id": "p1"}),
                meta: None,
            }]),
            ToolMessage::User("leaked continuation".into()),
            ToolMessage::ToolResult {
                call_id: "call-read".into(),
                name: "read_element".into(),
                content: "<p>canvas</p>".into(),
            },
        ]);
        assert_eq!(plan.previous.as_deref(), Some("interaction-read-calls"));
        assert_eq!(plan.messages.len(), 1, "{:?}", plan.messages);
        match &plan.messages[0] {
            ToolMessage::ToolResult { name, call_id, .. } => {
                assert_eq!(name, "read_element");
                assert_eq!(call_id, "call-read");
            }
            other => panic!("expected only the read_element result, got {other:?}"),
        }
    }
}
