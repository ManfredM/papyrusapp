//! DeepSeek-owned local continuation lifecycle (REQ-PAP-334 / DET-PAP-330).
use crate::llm::{ConversationKey, ConversationLease};
use crate::provider_runtime::*;

pub struct Policy;
struct Guard {
    _lease: Box<dyn ConversationLease>,
    key: Option<ConversationKey>,
}
impl CleanupGuard for Guard {
    fn after_delete(&mut self) -> Result<(), String> {
        if let Some(key) = self.key.take() {
            match crate::library_fs::remove_file(super::session::document_path(key.scope())) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "document deleted but DeepSeek local memory could not be removed: {error}"
                    ))
                }
            }
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl ProviderPolicy for Policy {
    fn provider(&self) -> &'static str {
        "deepseek"
    }

    fn holds_document_context(&self, key: &ConversationKey) -> bool {
        super::session::document_path(key.scope()).exists()
    }
    async fn cleanup(
        &self,
        _: &ProviderHost,
        action: &ContextAction,
    ) -> Result<Box<dyn CleanupGuard>, String> {
        match action {
            // Issue #1628: a provider switch releases the journal the same way.
            ContextAction::DeleteDocument(key) | ContextAction::ReleaseDocument(key) => {
                Ok(Box::new(Guard {
                    _lease: super::session::turn_lease(key.scope()).await,
                    key: Some(key.clone()),
                }))
            }
            _ => Ok(Box::new(EmptyGuard)),
        }
    }
}

#[cfg(test)]
impl Policy {
    pub(crate) async fn delete_document_journal(
        key: crate::llm::ConversationKey,
    ) -> Result<(), String> {
        let mut guard = Guard {
            _lease: super::session::turn_lease(key.scope()).await,
            key: Some(key),
        };
        guard.after_delete()
    }
}
