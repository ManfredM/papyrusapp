//! Neutral workflow coordination; private formats and provider policy stay out.
use crate::identities::{IdentityRegistry, IdentityRuntime};
use crate::llm::{
    ConversationKey, LlmClient, LlmError, ResolvedTurn, ToolSpec, TurnRouteRequest, TurnSelection,
};
use crate::model_registry::ModelRegistry;
use std::{path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct ProviderHost {
    pub models: Arc<ModelRegistry>,
    pub identities: Arc<IdentityRegistry>,
}
impl ProviderHost {
    pub fn profiles(&self, retired: bool) -> Result<Vec<PathBuf>, String> {
        let active = self.identities.current();
        let root = active
            .profile_dir
            .parent()
            .ok_or("identity profiles directory unavailable")?;
        let mut result: Vec<_> = self
            .identities
            .list()
            .into_iter()
            .map(|record| root.join(record.fingerprint))
            .collect();
        if retired {
            for record in self.identities.list_retired() {
                result.push(
                    self.identities
                        .retired_profile_path(&record.fingerprint)
                        .map_err(|e| e.to_string())?,
                );
            }
        }
        Ok(result)
    }
}

pub struct Preparation {
    pub host: ProviderHost,
    pub runtime: Arc<IdentityRuntime>,
    pub document_id: String,
    pub document_body: String,
    pub request: TurnRouteRequest,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CredentialMutation {
    Save,
    Remove,
}
pub enum ContextAction {
    DeleteDocument(ConversationKey),
    ReleaseDocument(ConversationKey),
    RetireProfile(PathBuf),
    DeleteRetiredProfile(PathBuf),
    Credential(CredentialMutation),
    EndpointChange,
    ReleaseAll,
    Resume,
}

/// The coordinator retains this token across the domain mutation. Completion
/// is explicit: dropping a failed/preflight-only operation does not commit it.
pub trait CleanupGuard: Send + Sync {
    fn after_delete(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}
pub struct EmptyGuard;
impl CleanupGuard for EmptyGuard {}
pub struct PreparedCleanup {
    guards: Vec<Box<dyn CleanupGuard>>,
}
impl PreparedCleanup {
    pub fn after_delete(&mut self) -> Result<(), String> {
        for guard in &mut self.guards {
            guard.after_delete()?;
        }
        Ok(())
    }
    pub fn finish(&mut self) -> Result<(), String> {
        for guard in &mut self.guards {
            guard.finish()?;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
pub trait ProviderPolicy: Send + Sync {
    fn provider(&self) -> &'static str {
        ""
    }
    fn initial_phase(&self, loading: bool) -> &'static str {
        if loading {
            "loading"
        } else {
            "generating"
        }
    }
    fn thinking_override(
        &self,
        _selection: &TurnSelection,
        level: Option<String>,
    ) -> Option<String> {
        level
    }
    fn tool_specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    fn system_prompt(&self) -> String {
        crate::authoring::tool_system_prompt()
    }
    async fn prepare(
        &self,
        client: Arc<dyn LlmClient>,
        preparation: Preparation,
    ) -> Result<Option<ResolvedTurn>, LlmError> {
        client.resolve_turn(preparation.request).await
    }
    fn after_turn(
        &self,
        _host: ProviderHost,
        _runtime: Arc<IdentityRuntime>,
        _id: String,
        _selection: &TurnSelection,
        _selected: bool,
    ) {
    }
    fn document_changed(
        &self,
        _host: ProviderHost,
        _runtime: Arc<IdentityRuntime>,
        _id: &str,
        _body: &str,
    ) {
    }
    async fn cleanup(
        &self,
        _host: &ProviderHost,
        _action: &ContextAction,
    ) -> Result<Box<dyn CleanupGuard>, String> {
        Ok(Box::new(EmptyGuard))
    }
    /// REQ-PAP-273 / DET-PAP-269 (issue #1628): whether this provider keeps a
    /// saved conversation for the owner, which a provider switch releases.
    fn holds_document_context(&self, _key: &ConversationKey) -> bool {
        false
    }
    fn save_credential(
        &self,
        models: &ModelRegistry,
        provider: &str,
        value: &str,
    ) -> Result<(), String> {
        models.save_provider_key(provider, value)
    }
}

pub async fn prepare_cleanup(
    host: &ProviderHost,
    action: &ContextAction,
    selected: Option<&str>,
) -> Result<PreparedCleanup, String> {
    let mut prepared = prepare_with(&super::policies(), host, action, selected).await?;
    // A deleted owner leaves no record of its last provider (issue #1628).
    if let (ContextAction::DeleteDocument(key), None) = (action, selected) {
        prepared
            .guards
            .push(Box::new(ForgetProvider(Some(key.clone()))));
    }
    Ok(prepared)
}
struct ForgetProvider(Option<ConversationKey>);
impl CleanupGuard for ForgetProvider {
    fn after_delete(&mut self) -> Result<(), String> {
        self.0
            .take()
            .map_or(Ok(()), |key| super::forget_conversation_provider(&key))
    }
}
async fn prepare_with(
    policies: &[&dyn ProviderPolicy],
    host: &ProviderHost,
    action: &ContextAction,
    selected: Option<&str>,
) -> Result<PreparedCleanup, String> {
    let mut guards = Vec::new();
    for policy in policies {
        if selected.is_none_or(|provider| policy.provider() == provider) {
            guards.push(policy.cleanup(host, action).await?);
        }
    }
    Ok(PreparedCleanup { guards })
}
pub fn document_changed(host: ProviderHost, runtime: Arc<IdentityRuntime>, id: &str, body: &str) {
    for policy in super::policies() {
        policy.document_changed(host.clone(), runtime.clone(), id, body);
    }
}

pub fn after_turn(
    host: ProviderHost,
    runtime: Arc<IdentityRuntime>,
    id: String,
    selected: &str,
    selection: &TurnSelection,
) {
    after_turn_with(&super::policies(), host, runtime, id, selected, selection);
}
fn after_turn_with(
    policies: &[&dyn ProviderPolicy],
    host: ProviderHost,
    runtime: Arc<IdentityRuntime>,
    id: String,
    selected: &str,
    selection: &TurnSelection,
) {
    for policy in policies {
        policy.after_turn(
            host.clone(),
            runtime.clone(),
            id.clone(),
            selection,
            policy.provider() == selected,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    type Events = Arc<Mutex<Vec<String>>>;
    struct Policy {
        name: &'static str,
        fail: bool,
        events: Events,
    }
    struct Guard {
        name: &'static str,
        events: Events,
    }
    impl Guard {
        fn record(&self, phase: &str) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:{phase}", self.name));
        }
    }
    impl CleanupGuard for Guard {
        fn after_delete(&mut self) -> Result<(), String> {
            self.record("after_delete");
            Ok(())
        }
        fn finish(&mut self) -> Result<(), String> {
            self.record("finish");
            Ok(())
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            self.record("drop");
        }
    }
    #[async_trait::async_trait]
    impl ProviderPolicy for Policy {
        fn after_turn(
            &self,
            _: ProviderHost,
            _: Arc<IdentityRuntime>,
            id: String,
            selection: &TurnSelection,
            selected: bool,
        ) {
            self.events.lock().unwrap().push(format!(
                "{}:{id}:{}:{:?}:{selected}",
                self.name, selection.mode, selection.reasoning_effort
            ));
        }
        fn provider(&self) -> &'static str {
            self.name
        }
        async fn cleanup(
            &self,
            _: &ProviderHost,
            _: &ContextAction,
        ) -> Result<Box<dyn CleanupGuard>, String> {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:prepare", self.name));
            if self.fail {
                return Err("unresolved cleanup".into());
            }
            Ok(Box::new(Guard {
                name: self.name,
                events: self.events.clone(),
            }))
        }
    }
    // CONFORMANCE: REQ-PAP-275 / UT-PAP-478
    // COUNTEREXAMPLE: an earlier guard is dropped before mutation, a refused
    // cleanup permits mutation, or an unselected owner performs cleanup.
    #[tokio::test]
    async fn ut_pap_478_cleanup_order_refusal_and_guard_lifetime() {
        let root = tempfile::tempdir().unwrap();
        let host = ProviderHost {
            models: Arc::new(ModelRegistry::fixed(vec![])),
            identities: Arc::new(
                IdentityRegistry::start(root.path(), crate::identities::Transport::Disabled)
                    .await
                    .unwrap(),
            ),
        };
        for selected in [None, Some("b"), Some("unknown")] {
            for failed in [None, Some("a"), Some("b")] {
                let events = Events::default();
                let a = Policy {
                    name: "a",
                    fail: failed == Some("a"),
                    events: events.clone(),
                };
                let b = Policy {
                    name: "b",
                    fail: failed == Some("b"),
                    events: events.clone(),
                };
                let result = prepare_with(
                    &[&a, &b],
                    &host,
                    &ContextAction::Credential(CredentialMutation::Remove),
                    selected,
                )
                .await;
                let mut expected = Vec::new();
                let mut acquired = Vec::new();
                let mut refused = false;
                for name in ["a", "b"] {
                    if selected.is_some_and(|value| value != name) {
                        continue;
                    }
                    expected.push(format!("{name}:prepare"));
                    if failed == Some(name) {
                        refused = true;
                        break;
                    }
                    acquired.push(name);
                }
                if let Ok(mut guard) = result {
                    assert!(!refused);
                    events.lock().unwrap().push("mutation".into());
                    expected.push("mutation".into());
                    guard.after_delete().unwrap();
                    expected.extend(acquired.iter().map(|name| format!("{name}:after_delete")));
                    guard.finish().unwrap();
                    expected.extend(acquired.iter().map(|name| format!("{name}:finish")));
                    drop(guard);
                } else {
                    assert!(refused);
                }
                expected.extend(acquired.iter().map(|name| format!("{name}:drop")));
                assert_eq!(*events.lock().unwrap(), expected);
            }
        }
        let events = Events::default();
        let a = Policy {
            name: "a",
            fail: false,
            events: events.clone(),
        };
        drop(
            prepare_with(&[&a], &host, &ContextAction::ReleaseAll, None)
                .await
                .unwrap(),
        );
        assert_eq!(*events.lock().unwrap(), ["a:prepare", "a:drop"]);
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: completion is not delivered to the inactive owner.
        events.lock().unwrap().clear();
        let b = Policy {
            name: "b",
            fail: false,
            events: events.clone(),
        };
        after_turn_with(
            &[&a, &b],
            host.clone(),
            host.identities.current(),
            "document-659".into(),
            "b",
            &TurnSelection {
                mode: "explicit".into(),
                reasoning_effort: Some("high".into()),
            },
        );
        assert_eq!(
            *events.lock().unwrap(),
            [
                "a:document-659:explicit:Some(\"high\"):false",
                "b:document-659:explicit:Some(\"high\"):true"
            ]
        );
    }
}
