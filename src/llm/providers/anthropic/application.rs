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
struct EndpointGuard {
    _leases: Vec<Box<dyn ConversationLease>>,
    paths: Vec<std::path::PathBuf>,
}
impl CleanupGuard for EndpointGuard {
    fn finish(&mut self) -> Result<(), String> {
        for path in self.paths.drain(..) {
            match crate::library_fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "Anthropic local memory could not be cleared for endpoint change: {error}"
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
        host: &ProviderHost,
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
            ContextAction::EndpointChange => {
                let mut leases = Vec::new();
                let mut paths = Vec::new();
                for profile in host.profiles(false)? {
                    let dir = profile.join("anthropic-context");
                    let entries = match crate::library_fs::read_dir(&dir) {
                        Ok(entries) => entries,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(format!("cannot read Anthropic context dir: {e}")),
                    };
                    for entry in entries {
                        let path = entry.map_err(|e| e.to_string())?.path();
                        if path.extension().and_then(|s| s.to_str()) == Some("json") {
                            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                                let scope = crate::llm::ConversationScope {
                                    profile_dir: &profile,
                                    document_id: stem,
                                };
                                leases.push(super::session::turn_lease(scope).await);
                                paths.push(path);
                            }
                        }
                    }
                }
                Ok(Box::new(EndpointGuard {
                    _leases: leases,
                    paths,
                }))
            }
            _ => Ok(Box::new(EmptyGuard)),
        }
    }
}
