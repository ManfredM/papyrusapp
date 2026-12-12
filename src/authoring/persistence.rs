//! Conversation persistence boundary shared by content owners (REQ-PAP-314).
//! Routing, streaming, recording and accounting remain in the authoring path.
use std::sync::Arc;

use crate::document_store::usage::{CodeModeRunRecord, DocumentUsage, ToolCallObservation};
use crate::llm::TokenUsage;
use crate::store::{ChatTurn, DocumentStore, StoreError};

pub(crate) use crate::document_store::model::drop_failed_attempt;

pub(crate) trait ConversationPersistence: Send + Sync {
    fn read_chat(&self, id: &str) -> Result<Vec<ChatTurn>, StoreError>;
    fn append_chat(&self, id: &str, turns: &[ChatTurn]) -> Result<(), StoreError>;
    /// DET-PAP-404: in one write, drop the failed attempt named by
    /// `replaces` ([`drop_failed_attempt`]) and append `turns`. Returns
    /// whether the attempt was dropped.
    fn append_chat_replacing(
        &self,
        id: &str,
        replaces: &str,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError>;
    fn read_usage(&self, id: &str) -> Result<DocumentUsage, StoreError>;
    fn account_calls(
        &self,
        id: &str,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError>;
    fn record_tool_calls(&self, _observations: &[ToolCallObservation]) -> Result<(), StoreError> {
        Ok(())
    }
    fn record_code_mode_run(&self, _run: CodeModeRunRecord) -> Result<(), StoreError> {
        Ok(())
    }
}

impl ConversationPersistence for DocumentStore {
    fn read_chat(&self, id: &str) -> Result<Vec<ChatTurn>, StoreError> {
        DocumentStore::read_chat(self, id)
    }
    fn append_chat(&self, id: &str, turns: &[ChatTurn]) -> Result<(), StoreError> {
        DocumentStore::append_chat(self, id, turns)
    }
    fn append_chat_replacing(
        &self,
        id: &str,
        replaces: &str,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError> {
        DocumentStore::append_chat_replacing(self, id, replaces, turns)
    }
    fn read_usage(&self, id: &str) -> Result<DocumentUsage, StoreError> {
        DocumentStore::read_usage(self, id)
    }
    fn account_calls(
        &self,
        id: &str,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError> {
        DocumentStore::account_calls(self, id, calls, provider, model)
    }
    fn record_tool_calls(&self, observations: &[ToolCallObservation]) -> Result<(), StoreError> {
        DocumentStore::record_tool_calls(self, observations)
    }
    fn record_code_mode_run(&self, run: CodeModeRunRecord) -> Result<(), StoreError> {
        DocumentStore::record_code_mode_run(self, run)
    }
}

impl<T: ConversationPersistence + ?Sized> ConversationPersistence for Arc<T> {
    fn read_chat(&self, id: &str) -> Result<Vec<ChatTurn>, StoreError> {
        self.as_ref().read_chat(id)
    }
    fn append_chat(&self, id: &str, turns: &[ChatTurn]) -> Result<(), StoreError> {
        self.as_ref().append_chat(id, turns)
    }
    fn append_chat_replacing(
        &self,
        id: &str,
        replaces: &str,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError> {
        self.as_ref().append_chat_replacing(id, replaces, turns)
    }
    fn read_usage(&self, id: &str) -> Result<DocumentUsage, StoreError> {
        self.as_ref().read_usage(id)
    }
    fn account_calls(
        &self,
        id: &str,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError> {
        self.as_ref().account_calls(id, calls, provider, model)
    }
    fn record_tool_calls(&self, observations: &[ToolCallObservation]) -> Result<(), StoreError> {
        self.as_ref().record_tool_calls(observations)
    }
    fn record_code_mode_run(&self, run: CodeModeRunRecord) -> Result<(), StoreError> {
        self.as_ref().record_code_mode_run(run)
    }
}
