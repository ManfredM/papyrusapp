//! Provider-neutral conversation binding facts (REQ-PAP-273 / DET-PAP-269).
//! Native response identifiers and journal schemas belong to the adapter.

use super::LlmClient;
use std::{path::Path, sync::Arc};

#[derive(Clone, Copy)]
pub struct ConversationScope<'a> {
    pub profile_dir: &'a Path,
    pub document_id: &'a str,
}

#[derive(Clone, Debug)]
pub struct ConversationKey {
    pub profile_dir: std::path::PathBuf,
    pub document_id: String,
}
impl ConversationKey {
    pub fn scope(&self) -> ConversationScope<'_> {
        ConversationScope {
            profile_dir: &self.profile_dir,
            document_id: &self.document_id,
        }
    }
}

/// Opaque provider-owned lifecycle protection, held through terminal history.
pub trait ConversationLease: Send + Sync {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAvailability {
    OnDemand,
    Included,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversationContext {
    pub history: HistoryAvailability,
    pub requires_document_revision: bool,
}

pub struct BoundConversation {
    pub client: Arc<dyn LlmClient>,
    pub context: ConversationContext,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ChatRequest, LlmError, TokenStream};

    struct UnboundClient;
    #[async_trait::async_trait]
    impl LlmClient for UnboundClient {
        // A name resembling a provider is not a context capability.
        fn name(&self) -> String {
            "xai/unbound-fixture".into()
        }
        async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
            panic!("binding must not perform inference")
        }
    }

    #[tokio::test]
    async fn ut_pap_478_default_context_is_opt_in_and_side_effect_free() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: a default client creates private state or claims
        // included history merely because its display name contains xAI.
        let directory = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: directory.path(),
            document_id: "document-a",
        };
        let client = UnboundClient;
        assert!(client.acquire_conversation_lease(scope).await.is_none());
        assert!(client
            .bind_conversation(scope, &[])
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            crate::library_fs::read_dir(directory.path())
                .unwrap()
                .count(),
            0
        );
    }
}
