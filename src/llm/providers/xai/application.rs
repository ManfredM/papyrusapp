//! xAI-owned lifecycle policy (REQ-PAP-275), independent of HTTP.
use super::context::Context;
use crate::provider_runtime::*;
use std::path::Path;
pub struct Policy;
struct Guard {
    _lease: tokio::sync::OwnedRwLockWriteGuard<()>,
}
impl CleanupGuard for Guard {}
#[async_trait::async_trait]
impl ProviderPolicy for Policy {
    fn provider(&self) -> &'static str {
        "xai"
    }
    fn holds_document_context(&self, key: &crate::llm::ConversationKey) -> bool {
        super::session::document_path(key.scope()).exists()
    }
    async fn cleanup(
        &self,
        host: &ProviderHost,
        action: &ContextAction,
    ) -> Result<Box<dyn CleanupGuard>, String> {
        if let ContextAction::Resume = action {
            resume_all(host).await?;
            return Ok(Box::new(EmptyGuard));
        }
        let path = match action {
            ContextAction::DeleteDocument(key) | ContextAction::ReleaseDocument(key) => {
                let path = super::session::document_path(key.scope());
                invalidate(&path)?;
                Some(path)
            }
            _ => None,
        };
        let guard = Guard {
            _lease: super::cleanup::lifecycle().clone().write_owned().await,
        };
        match action {
            ContextAction::DeleteDocument(_) | ContextAction::ReleaseDocument(_) => {
                release_document(host, path.as_ref().unwrap()).await?
            }
            ContextAction::RetireProfile(profile) => {
                release_profile(host, profile).await.map_err(|_| {
                    "Grok remote cleanup remains unresolved; the identity and credential were kept"
                        .to_string()
                })?
            }
            ContextAction::DeleteRetiredProfile(profile) => release_profile(host, profile).await?,
            ContextAction::Credential(_)
            | ContextAction::EndpointChange
            | ContextAction::ReleaseAll => release_all(host).await?,
            ContextAction::Resume => unreachable!(),
        }
        Ok(Box::new(guard))
    }
}
pub(crate) fn invalidate(path: &Path) -> Result<(), String> {
    crate::llm::xai::journal::Journal::new(path)
        .invalidate()
        .map_err(|_| failure())
}

pub(crate) async fn release_profile(state: &ProviderHost, profile: &Path) -> Result<(), String> {
    let directory = profile.join("grok-context");
    let entries = match crate::library_fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(failure()),
    };
    for entry in entries {
        let path = entry.map_err(|_| failure())?.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            release_document(state, &path).await?;
        }
    }
    Ok(())
}

fn failure() -> String {
    crate::llm::xai::cleanup::pending().to_string()
}

/// Caller holds the Grok lifecycle write lease through any following secret
/// mutation. No network call is made using a mismatched endpoint/account.
pub(crate) async fn release_document(state: &ProviderHost, path: &Path) -> Result<(), String> {
    release_document_mode(state, path, true).await
}

async fn release_document_mode(
    state: &ProviderHost,
    path: &Path,
    release: bool,
) -> Result<(), String> {
    let Some(context) = Context::load(path).map_err(|_| failure())? else {
        return Ok(());
    };
    if !release && context.cleanup.is_empty() {
        return Ok(());
    }
    if !context.active
        && context.cleanup.is_empty()
        && context.responses.is_empty()
        && context.files.is_empty()
        && !context.in_flight
        && !context.uncertain
    {
        return Ok(());
    }
    let clients = state.models.snapshot();
    let client = clients
        .iter()
        .filter(|entry| entry.provider == "xai")
        .filter_map(|entry| entry.client.as_ref())
        .find(|client| {
            client
                .persistent_context_identity()
                .is_some_and(|(endpoint, account)| {
                    endpoint.trim_end_matches('/') == context.scope.endpoint.trim_end_matches('/')
                        && account == context.scope.account
                })
        })
        .ok_or_else(failure)?;
    if release {
        client
            .release_saved_context(path)
            .await
            .map_err(|_| failure())
    } else {
        client
            .resume_saved_context(path)
            .await
            .map_err(|_| failure())
    }
}

pub(crate) async fn resume_all(state: &ProviderHost) -> Result<(), String> {
    let _guard = crate::llm::xai::cleanup::lifecycle().write().await;
    for profile in state.profiles(true)? {
        let directory = profile.join("grok-context");
        let entries = match crate::library_fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(failure()),
        };
        for entry in entries {
            let path = entry.map_err(|_| failure())?.path();
            if path.extension().and_then(|s| s.to_str()) == Some("json") {
                release_document_mode(state, &path, false).await?;
            }
        }
    }
    Ok(())
}

pub(crate) async fn release_all(state: &ProviderHost) -> Result<(), String> {
    for profile in state.profiles(true)? {
        release_profile(state, &profile).await?;
    }
    Ok(())
}
