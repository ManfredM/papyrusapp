//! Content seams for the complete existing conversation, not a second runner.
use super::persistence::ConversationPersistence;
use super::turn::ConversationDomain;
use crate::llm::ToolSpec;
use crate::store::StoreError;
use std::sync::Arc;

/// REQ-PAP-314 / DET-PAP-309. Provider selection, transcript recording,
/// streaming, helper dispatch and cancellation belong to the caller.
pub(crate) trait ConversationContentAdapter: Send + Sync {
    fn id(&self) -> &str;
    fn instructions(&self) -> String;
    fn context(&self) -> String;
    fn tools(&self) -> Vec<ToolSpec>;
    fn persistence(&self) -> Arc<dyn ConversationPersistence>;
    fn domain(&self) -> &dyn ConversationDomain;
    /// An immutable content view, created when a normal helper is dispatched.
    fn helper_snapshot(&self) -> Arc<dyn ConversationContentAdapter>;
    /// Publish the complete candidate and its single turn-history entry.
    fn commit(&self) -> Result<serde_json::Value, StoreError>;
    /// REQ-PAP-356 / DET-PAP-349 (issue #1933): structured library items
    /// presented during this turn, persisted additively on `ChatTurn`.
    fn presented_library_items(&self) -> Option<crate::store::LibraryPresentation> {
        None
    }
    /// REQ-PAP-460 / DET-PAP-484 (issue #2202): optional target reference for
    /// an inline or style comment turn, persisted additively on `ChatTurn`.
    fn comment_reference(&self) -> Option<crate::store::CommentReference> {
        None
    }
}
