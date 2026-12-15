//! Gemini-owned retained interaction lifecycle (REQ-PAP-275).
use crate::provider_runtime::*;
use std::{path::Path, sync::Arc};

pub struct Policy;
struct Guard {
    _lifecycle: Option<tokio::sync::OwnedRwLockWriteGuard<()>>,
}
impl CleanupGuard for Guard {}

fn lifecycle() -> &'static Arc<tokio::sync::RwLock<()>> {
    static LIFECYCLE: std::sync::OnceLock<Arc<tokio::sync::RwLock<()>>> =
        std::sync::OnceLock::new();
    LIFECYCLE.get_or_init(|| Arc::new(tokio::sync::RwLock::new(())))
}

fn failure() -> String {
    "Gemini remote cleanup remains unresolved; the document, identity and credential were kept"
        .to_string()
}

async fn release_path(host: &ProviderHost, path: &Path) -> Result<(), String> {
    cleanup_path(host, path, true).await
}

async fn resume_path(host: &ProviderHost, path: &Path) -> Result<(), String> {
    cleanup_path(host, path, false).await
}

async fn cleanup_path(
    host: &ProviderHost,
    path: &Path,
    release_active: bool,
) -> Result<(), String> {
    let Some((endpoint, account)) = super::session::identity(path).map_err(|_| failure())? else {
        return Ok(());
    };
    let client = host
        .models
        .snapshot()
        .into_iter()
        .filter(|entry| entry.provider == "gemini")
        .filter_map(|entry| entry.client)
        .find(|client| {
            client.persistent_context_identity().is_some_and(
                |(candidate_endpoint, candidate_account)| {
                    candidate_endpoint.trim_end_matches('/') == endpoint.trim_end_matches('/')
                        && candidate_account == account
                },
            )
        })
        .ok_or_else(failure)?;
    if release_active {
        client.release_saved_context(path).await
    } else {
        client.resume_saved_context(path).await
    }
    .map_err(|_| failure())
}

async fn resume_profile(host: &ProviderHost, profile: &Path) -> Result<(), String> {
    let directory = profile.join("gemini-context");
    let entries = match crate::library_fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(failure()),
    };
    for entry in entries {
        let path = entry.map_err(|_| failure())?.path();
        if path.extension().and_then(|value| value.to_str()) == Some("json") {
            resume_path(host, &path).await?;
        }
    }
    Ok(())
}

async fn release_profile(host: &ProviderHost, profile: &Path) -> Result<(), String> {
    let directory = profile.join("gemini-context");
    let entries = match crate::library_fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(failure()),
    };
    for entry in entries {
        let path = entry.map_err(|_| failure())?.path();
        if path.extension().and_then(|value| value.to_str()) == Some("json") {
            release_path(host, &path).await?;
        }
    }
    Ok(())
}

#[async_trait::async_trait]
impl ProviderPolicy for Policy {
    fn provider(&self) -> &'static str {
        "gemini"
    }

    async fn prepare(
        &self,
        client: Arc<dyn crate::llm::LlmClient>,
        mut preparation: Preparation,
    ) -> Result<Option<crate::llm::ResolvedTurn>, crate::llm::LlmError> {
        if let Some(scope) = preparation.request.scope.as_ref() {
            if let Err(error) = client
                .resume_saved_context(&super::session::document_path(scope.scope()))
                .await
            {
                if super::session::is_ownership_mismatch(&error) {
                    return Err(crate::llm::LlmError::Protocol(failure()));
                }
            }
        }
        // REQ-PAP-354 / IT-PAP-268: current local orientation, no foreign insight.
        if client.auto_policy_is_current().is_some()
            && preparation.request.document_context.is_none()
        {
            preparation.request.document_context = Some(crate::document_insights::context_packet(
                &preparation.document_body,
                &preparation.request.instruction,
                None,
            ));
        }
        client.resolve_turn(preparation.request).await
    }

    fn holds_document_context(&self, key: &crate::llm::ConversationKey) -> bool {
        super::session::document_path(key.scope()).exists()
    }
    async fn cleanup(
        &self,
        host: &ProviderHost,
        action: &ContextAction,
    ) -> Result<Box<dyn CleanupGuard>, String> {
        let guard = lifecycle().clone().write_owned().await;
        match action {
            ContextAction::DeleteDocument(key) | ContextAction::ReleaseDocument(key) => {
                release_path(host, &super::session::document_path(key.scope())).await?
            }
            ContextAction::RetireProfile(profile)
            | ContextAction::DeleteRetiredProfile(profile) => {
                release_profile(host, profile).await?
            }
            ContextAction::Credential(_)
            | ContextAction::EndpointChange
            | ContextAction::ReleaseAll => {
                for profile in host.profiles(true)? {
                    release_profile(host, &profile).await?;
                }
            }
            ContextAction::Resume => {
                for profile in host.profiles(true)? {
                    resume_profile(host, &profile).await?;
                }
            }
        }
        Ok(Box::new(Guard {
            _lifecycle: Some(guard),
        }))
    }
}
