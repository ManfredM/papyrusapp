//! OpenAI-owned document context persistence and lifecycle (REQ-PAP-273).
/// Decode and retire an adapter-owned handle only after confirmed remote release.
pub async fn release_saved_context(
    client: &dyn crate::llm::LlmClient,
    path: &std::path::Path,
) -> Result<(), crate::llm::LlmError> {
    use crate::llm::LlmError;
    let bytes = crate::library_fs::read(path)
        .map_err(|e| LlmError::Protocol(format!("cannot read saved OpenAI conversation: {e}")))?;
    let state: OpenAiConversationState = serde_json::from_slice(&bytes)
        .map_err(|e| LlmError::Protocol(format!("invalid saved OpenAI conversation: {e}")))?;
    client.release_remote_context(&state.id).await?;
    crate::library_fs::remove_file(path).map_err(|e| {
        LlmError::Protocol(format!(
            "OpenAI conversation released but its local handle could not be removed: {e}"
        ))
    })?;
    Ok(())
}
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
/// The minimal locally persisted handle for provider-held OpenAI context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAiConversationState {
    pub version: u8,
    pub id: String,
}

/// Shared invalidation state connecting OpenAI execution to the durable
/// identity/document sidecar guard.
#[derive(Clone)]
pub struct OpenAiConversationLease {
    state: OpenAiConversationState,
    active: Arc<AtomicBool>,
}

impl OpenAiConversationLease {
    pub fn new(state: OpenAiConversationState) -> Self {
        Self {
            state,
            active: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn state(&self) -> &OpenAiConversationState {
        &self.state
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn invalidate(&self) {
        self.active.store(false, Ordering::SeqCst);
    }
}

/// Opaque canonical output from OpenAI's stateless compaction endpoint.
/// Papyrus validates only its local prefix binding and forwards `output`
/// unchanged; it never interprets or renders these provider-owned items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenAiCompactionState {
    pub version: u8,
    pub covered_entries: usize,
    pub prefix_sha256: String,
    pub output: Vec<Value>,
}
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
pub(crate) static OPENAI_CONTEXT_LOCKS: OnceLock<
    Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
> = OnceLock::new();
pub(crate) static OPENAI_CONTEXT_LIFECYCLE: OnceLock<Arc<tokio::sync::RwLock<()>>> =
    OnceLock::new();
pub(crate) static OPENAI_CONTEXT_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(super) struct TurnLease {
    _lifecycle: tokio::sync::OwnedRwLockReadGuard<()>,
    _document: tokio::sync::OwnedMutexGuard<()>,
}
impl crate::llm::ConversationLease for TurnLease {}
pub(super) async fn turn_lease(scope: crate::llm::ConversationScope<'_>) -> TurnLease {
    let lifecycle = OPENAI_CONTEXT_LIFECYCLE
        .get_or_init(|| Arc::new(tokio::sync::RwLock::new(())))
        .clone()
        .read_owned()
        .await;
    let key = openai_context_path(scope.profile_dir, scope.document_id)
        .display()
        .to_string();
    TurnLease {
        _lifecycle: lifecycle,
        _document: openai_context_lock(&key).lock_owned().await,
    }
}

pub(crate) fn openai_context_path(profile: &std::path::Path, id: &str) -> std::path::PathBuf {
    profile.join("openai-context").join(format!("{id}.json"))
}

pub(crate) fn openai_conversation_path(profile: &std::path::Path, id: &str) -> std::path::PathBuf {
    profile
        .join("openai-conversations")
        .join(format!("{id}.json"))
}

pub(crate) fn openai_context_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    OPENAI_CONTEXT_LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("OpenAI context lock registry poisoned")
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

pub(crate) fn remove_openai_context_locks_under(directory: &std::path::Path) {
    let Some(locks) = OPENAI_CONTEXT_LOCKS.get() else {
        return;
    };
    locks
        .lock()
        .expect("OpenAI context lock registry poisoned")
        .retain(|key, _| !std::path::Path::new(key).starts_with(directory));
}

pub(crate) fn read_openai_context(
    profile: &std::path::Path,
    id: &str,
) -> Option<crate::llm::OpenAiCompactionState> {
    let bytes = crate::library_fs::read(openai_context_path(profile, id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn write_openai_context(
    profile: &std::path::Path,
    id: &str,
    context: &crate::llm::OpenAiCompactionState,
) -> std::io::Result<()> {
    let path = openai_context_path(profile, id);
    let directory = path.parent().expect("OpenAI context path has parent");
    crate::library_fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".{id}.json.tmp"));
    crate::library_fs::write(&temporary, serde_json::to_vec_pretty(context)?)?;
    crate::library_fs::rename(temporary, path)
}

pub(crate) fn read_openai_conversation(
    profile: &std::path::Path,
    id: &str,
) -> Option<crate::llm::OpenAiConversationState> {
    let bytes = crate::library_fs::read(openai_conversation_path(profile, id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn write_openai_conversation(
    profile: &std::path::Path,
    id: &str,
    conversation: &crate::llm::OpenAiConversationState,
) -> std::io::Result<()> {
    let path = openai_conversation_path(profile, id);
    let directory = path.parent().expect("OpenAI conversation path has parent");
    crate::library_fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".{id}.json.tmp"));
    crate::library_fs::write(&temporary, serde_json::to_vec_pretty(conversation)?)?;
    crate::library_fs::rename(temporary, path)
}

/// Keeps durable OpenAI state aligned with a use-time Conversation fallback.
/// The per-document and lifecycle locks outlive this guard, so cleanup cannot
/// race credential removal or another turn for the same document.
pub(super) struct OpenAiConversationPersistenceGuard {
    pub(super) lease: crate::llm::OpenAiConversationLease,
    pub(super) conversation_path: std::path::PathBuf,
    pub(super) context_path: std::path::PathBuf,
}

impl Drop for OpenAiConversationPersistenceGuard {
    fn drop(&mut self) {
        if self.lease.is_active() {
            return;
        }
        for path in [&self.conversation_path, &self.context_path] {
            if let Err(error) = crate::library_fs::remove_file(path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    crate::llm::openai::record_lifecycle(
                        crate::llm::openai::OpenAiLifecycleAction::Fallback,
                        crate::llm::openai::OpenAiLifecycleOutcome::Failed,
                        Some(crate::llm::openai::OpenAiLifecycleStage::LocalState),
                        None,
                        None,
                        None,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_354_invalidated_openai_lease_removes_durable_sidecars() {
        // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
        // COUNTEREXAMPLE: the in-memory fallback succeeds but the stale
        // Conversation or compaction sidecar is resumed on the next turn.
        let directory = tempfile::tempdir().unwrap();
        let conversation_path = directory.path().join("conversation.json");
        let context_path = directory.path().join("context.json");
        crate::library_fs::write(&conversation_path, b"stale").unwrap();
        crate::library_fs::write(&context_path, b"stale").unwrap();
        let lease = crate::llm::OpenAiConversationLease::new(crate::llm::OpenAiConversationState {
            version: 1,
            id: "conv_stale".into(),
        });
        lease.invalidate();
        drop(OpenAiConversationPersistenceGuard {
            lease,
            conversation_path: conversation_path.clone(),
            context_path: context_path.clone(),
        });
        assert!(!conversation_path.exists());
        assert!(!context_path.exists());
    }
}
