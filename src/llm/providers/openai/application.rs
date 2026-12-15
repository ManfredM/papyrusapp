//! OpenAI application policy; no HTTP dependencies (REQ-PAP-273/275).
use super::{insights, session::*};
use crate::llm::{ConversationKey, LlmClient, LlmError, ResolvedTurn, ToolSpec, TurnSelection};
use crate::provider_runtime::*;
use std::{path::Path, sync::Arc};

pub struct Policy;
struct Guard {
    lifecycle: Option<tokio::sync::OwnedRwLockWriteGuard<()>>,
    document: Option<tokio::sync::OwnedMutexGuard<()>>,
    deleted: Option<ConversationKey>,
}
impl CleanupGuard for Guard {
    fn finish(&mut self) -> Result<(), String> {
        if let Some(key) = self.deleted.take() {
            let insight = key
                .profile_dir
                .join("openai-insights")
                .join(format!("{}.json", key.document_id));
            insights::cancel_document_insight_task(&insight);
            let context = openai_context_path(&key.profile_dir, &key.document_id);
            for (path, label) in [(&insight, "insight"), (&context, "context")] {
                match crate::library_fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!(
                        "document was deleted but its OpenAI {label} could not be removed: {error}"
                    ))
                    }
                }
            }
            self.document.take();
            if let Some(locks) = OPENAI_CONTEXT_LOCKS.get() {
                locks
                    .lock()
                    .expect("OpenAI context lock registry poisoned")
                    .remove(&context.display().to_string());
            }
        }
        Ok(())
    }
}
async fn lifecycle() -> tokio::sync::OwnedRwLockWriteGuard<()> {
    OPENAI_CONTEXT_LIFECYCLE
        .get_or_init(|| Arc::new(tokio::sync::RwLock::new(())))
        .clone()
        .write_owned()
        .await
}
fn client(host: &ProviderHost) -> Option<Arc<dyn LlmClient>> {
    host.models
        .snapshot()
        .into_iter()
        .find(|entry| entry.provider == "openai")
        .and_then(|entry| entry.client)
}
async fn release_profile(host: &ProviderHost, profile: &Path) -> Result<(), String> {
    let conversations = profile.join("openai-conversations");
    if conversations.is_dir() {
        let client = client(host).ok_or(
            "OpenAI conversations cannot be released without the configured OpenAI client",
        )?;
        for entry in crate::library_fs::read_dir(&conversations)
            .map_err(|e| format!("cannot inspect saved OpenAI conversations: {e}"))?
        {
            let path = entry
                .map_err(|e| format!("cannot inspect saved OpenAI conversation: {e}"))?
                .path();
            if path.extension().and_then(|v| v.to_str()) == Some("json") {
                client.release_saved_context(&path).await.map_err(|e| {
                    format!(
                        "OpenAI conversation cleanup failed; its local handle was retained: {e}"
                    )
                })?;
            }
        }
    }
    let insight = profile.join("openai-insights");
    insights::cancel_document_insight_tasks_under(&insight);
    let context = profile.join("openai-context");
    remove_openai_context_locks_under(&context);
    for directory in [insight, context, conversations] {
        if let Err(error) = crate::library_fs::remove_dir_all(directory) {
            if error.kind() != std::io::ErrorKind::NotFound {
                super::record_lifecycle(
                    super::OpenAiLifecycleAction::Release,
                    super::OpenAiLifecycleOutcome::Failed,
                    Some(super::OpenAiLifecycleStage::LocalState),
                    None,
                    None,
                    None,
                );
                return Err(format!(
                    "local OpenAI context could not be cleared: {error}"
                ));
            }
        }
    }
    Ok(())
}

#[async_trait::async_trait]
impl ProviderPolicy for Policy {
    fn provider(&self) -> &'static str {
        "openai"
    }
    fn initial_phase(&self, _: bool) -> &'static str {
        "routing"
    }
    fn thinking_override(
        &self,
        selection: &TurnSelection,
        level: Option<String>,
    ) -> Option<String> {
        if selection.mode == "automatic" {
            None
        } else {
            level
        }
    }
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![super::task_intent_tool_spec()]
    }
    fn system_prompt(&self) -> String {
        super::prompt::openai_tool_system_prompt()
    }
    async fn prepare(
        &self,
        client: Arc<dyn LlmClient>,
        preparation: Preparation,
    ) -> Result<Option<ResolvedTurn>, LlmError> {
        let Preparation {
            host,
            runtime,
            document_id,
            document_body,
            mut request,
        } = preparation;
        request.insight = if request.selection.mode == "automatic" {
            insights::prepare_document_insight_with_client(
                Some(client.clone()),
                host.models,
                runtime.clone(),
                &document_id,
            )
            .await
        } else {
            insights::routing_document_insight(&runtime, &document_id)
        };
        request.document_context = Some(crate::document_insights::context_packet(
            &document_body,
            &request.instruction,
            request.insight.as_deref(),
        ));
        client.resolve_turn(request).await
    }
    fn after_turn(
        &self,
        host: ProviderHost,
        runtime: Arc<crate::identities::IdentityRuntime>,
        id: String,
        selection: &TurnSelection,
        selected: bool,
    ) {
        insights::schedule_document_insight(
            host.models,
            runtime,
            id,
            selected && selection.mode == "automatic",
        );
    }
    fn document_changed(
        &self,
        host: ProviderHost,
        runtime: Arc<crate::identities::IdentityRuntime>,
        id: &str,
        body: &str,
    ) {
        insights::observe_document_insight(&runtime, id, body);
        insights::schedule_document_insight(host.models, runtime, id.into(), false);
    }
    fn holds_document_context(&self, key: &ConversationKey) -> bool {
        openai_conversation_path(&key.profile_dir, &key.document_id).exists()
            || openai_context_path(&key.profile_dir, &key.document_id).exists()
    }
    async fn cleanup(
        &self,
        host: &ProviderHost,
        action: &ContextAction,
    ) -> Result<Box<dyn CleanupGuard>, String> {
        let mut guard = Guard {
            lifecycle: None,
            document: None,
            deleted: None,
        };
        match action {
            ContextAction::DeleteDocument(key) => {
                let context = openai_context_path(&key.profile_dir, &key.document_id);
                guard.document = Some(
                    openai_context_lock(&context.display().to_string())
                        .lock_owned()
                        .await,
                );
                let path = openai_conversation_path(&key.profile_dir, &key.document_id);
                if path.exists() {
                    let client = client(host).ok_or("document retains an OpenAI conversation but no OpenAI client is configured")?;
                    client.release_saved_context(&path).await.map_err(|e|format!("document was not deleted because its OpenAI conversation could not be released: {e}"))?;
                }
                guard.deleted = Some(key.clone());
            }
            // Issue #1628: a provider switch releases the saved conversation;
            // the document and its insight stay.
            ContextAction::ReleaseDocument(key) => {
                let context = openai_context_path(&key.profile_dir, &key.document_id);
                guard.document = Some(
                    openai_context_lock(&context.display().to_string())
                        .lock_owned()
                        .await,
                );
                let path = openai_conversation_path(&key.profile_dir, &key.document_id);
                if path.exists() {
                    let client = client(host).ok_or("the earlier OpenAI conversation cannot be released without the configured OpenAI client")?;
                    client.release_saved_context(&path).await.map_err(|e| {
                        format!("the earlier OpenAI conversation could not be released: {e}")
                    })?;
                }
                // Its compacted earlier conversation goes too.
                match crate::library_fs::remove_file(&context) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!(
                            "the earlier OpenAI conversation summary could not be removed: {error}"
                        ))
                    }
                }
            }
            ContextAction::RetireProfile(profile) => {
                guard.lifecycle = Some(lifecycle().await);
                OPENAI_CONTEXT_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                release_profile(host,profile).await.map_err(|_| "OpenAI context cleanup must succeed before retirement; the identity is unchanged".to_string())?;
            }
            ContextAction::Credential(CredentialMutation::Remove)
            | ContextAction::EndpointChange
            | ContextAction::ReleaseAll => {
                guard.lifecycle = Some(lifecycle().await);
                OPENAI_CONTEXT_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                for profile in host.profiles(false)? {
                    release_profile(host, &profile).await?;
                }
            }
            _ => {}
        }
        Ok(Box::new(guard))
    }
}
