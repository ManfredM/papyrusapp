//! The style persistence adapter uses the document transcript and ledger schemas.
//! It has no provider, orchestration, events or accounting implementation.
use super::*;
use crate::authoring::persistence::ConversationPersistence;
use crate::document_store::usage::{DocumentUsage, UsageOrigin};
use crate::llm::TokenUsage;
use crate::store::{ChatTurn, StoreError};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ConversationRecord {
    history: Vec<ChatTurn>,
    usage: DocumentUsage,
}

fn store_error(error: StyleWorkspaceError) -> StoreError {
    match error {
        StyleWorkspaceError::Io(error) => StoreError::Io(error),
        error => StoreError::InvalidState(error.to_string()),
    }
}

impl ConversationRecord {
    /// Common transcript and usage are the only conversation authority.
    fn from_snapshot(snapshot: &Snapshot) -> Result<Self, StoreError> {
        if let Some(record) = &snapshot.conversation {
            return Ok(record.clone());
        }
        Ok(Self {
            history: Vec::new(),
            usage: DocumentUsage::from_observations(UsageOrigin::Fresh, BTreeMap::new()),
        })
    }
}

impl ConversationPersistence for StyleWorkspaceStore {
    fn read_chat(&self, id: &str) -> Result<Vec<ChatTurn>, StoreError> {
        let _guard = self.lock.lock().expect("style workspace lock");
        Ok(ConversationRecord::from_snapshot(&self.require(id).map_err(store_error)?)?.history)
    }
    fn append_chat(&self, id: &str, turns: &[ChatTurn]) -> Result<(), StoreError> {
        let _guard = self.lock.lock().expect("style workspace lock");
        let mut snapshot = self.require(id).map_err(store_error)?;
        let mut record = ConversationRecord::from_snapshot(&snapshot)?;
        record.history.extend_from_slice(turns);
        snapshot.conversation = Some(record);
        self.commit(snapshot).map_err(store_error)
    }
    fn append_chat_replacing(
        &self,
        id: &str,
        replaces: &str,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError> {
        let _guard = self.lock.lock().expect("style workspace lock");
        let mut snapshot = self.require(id).map_err(store_error)?;
        let mut record = ConversationRecord::from_snapshot(&snapshot)?;
        let dropped =
            crate::authoring::persistence::drop_failed_attempt(&mut record.history, replaces);
        record.history.extend_from_slice(turns);
        snapshot.conversation = Some(record);
        self.commit(snapshot).map_err(store_error)?;
        Ok(dropped)
    }
    fn read_usage(&self, id: &str) -> Result<DocumentUsage, StoreError> {
        let _guard = self.lock.lock().expect("style workspace lock");
        Ok(ConversationRecord::from_snapshot(&self.require(id).map_err(store_error)?)?.usage)
    }
    fn account_calls(
        &self,
        id: &str,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError> {
        let _guard = self.lock.lock().expect("style workspace lock");
        let mut snapshot = self.require(id).map_err(store_error)?;
        let mut record = ConversationRecord::from_snapshot(&snapshot)?;
        record.usage.observe_calls(calls, provider, model)?;
        let usage = record.usage.clone();
        snapshot.conversation = Some(record);
        self.commit(snapshot).map_err(store_error)?;
        Ok(usage)
    }
}
