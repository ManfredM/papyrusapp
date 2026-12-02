//! Anthropic-owned application policy (REQ-PAP-273/275).
use crate::llm::{ConversationKey, ConversationLease, TurnSelection};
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
                        "document deleted but Anthropic local memory could not be removed: {error}"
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
        "anthropic"
    }
    fn initial_phase(&self, _: bool) -> &'static str {
        "routing"
    }
    fn thinking_override(&self, _: &TurnSelection, _: Option<String>) -> Option<String> {
        None
    }
    fn save_credential(
        &self,
        models: &crate::model_registry::ModelRegistry,
        _: &str,
        value: &str,
    ) -> Result<(), String> {
        models.save_anthropic_key(value)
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
