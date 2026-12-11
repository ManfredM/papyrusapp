//! OpenAI-owned orientation and refresh policy (REQ-PAP-273).
use crate::model_registry::ModelRegistry;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};
type DocumentInsightTask = (u64, tokio::task::JoinHandle<()>);
static DOCUMENT_INSIGHT_TASKS: OnceLock<Mutex<HashMap<String, DocumentInsightTask>>> =
    OnceLock::new();
static DOCUMENT_INSIGHT_ATTEMPTS: OnceLock<Mutex<HashMap<String, std::time::Instant>>> =
    OnceLock::new();
static DOCUMENT_INSIGHT_LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();
static NEXT_DOCUMENT_INSIGHT_TASK: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

struct DocumentInsightTaskCleanup {
    key: String,
    generation: u64,
}

impl Drop for DocumentInsightTaskCleanup {
    fn drop(&mut self) {
        let Some(tasks) = DOCUMENT_INSIGHT_TASKS.get() else {
            return;
        };
        let mut tasks = tasks.lock().expect("insight task lock poisoned");
        if tasks
            .get(&self.key)
            .is_some_and(|(generation, _)| *generation == self.generation)
        {
            tasks.remove(&self.key);
        }
    }
}
pub(crate) fn document_insight_path(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> std::path::PathBuf {
    ctx.profile_dir
        .join("openai-insights")
        .join(format!("{id}.json"))
}

pub(crate) fn read_document_insight(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Option<crate::document_insights::DocumentInsight> {
    let bytes = crate::library_fs::read(document_insight_path(ctx, id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn write_document_insight(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    insight: &crate::document_insights::DocumentInsight,
) -> std::io::Result<()> {
    let path = document_insight_path(ctx, id);
    let directory = path.parent().expect("insight path has parent");
    crate::library_fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(".{id}.json.tmp"));
    crate::library_fs::write(&temporary, serde_json::to_vec_pretty(insight)?)?;
    crate::library_fs::rename(temporary, path)
}

pub(crate) fn routing_document_insight(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Option<String> {
    let mut insight = read_document_insight(ctx, id)?;
    // The background debounce must never create a window where an already
    // stale insight is still sent to the router. Account for the current
    // document synchronously; the clock only decides when regeneration runs.
    let document = ctx.store.read(id).ok()?;
    crate::document_insights::observe(&mut insight, &document.body_html);
    if read_document_insight(ctx, id).as_ref() != Some(&insight) {
        let _ = write_document_insight(ctx, id, &insight);
    }
    crate::document_insights::routing_payload(&insight)
}

pub(crate) fn observe_document_insight(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    body_html: &str,
) {
    let Some(mut insight) = read_document_insight(ctx, id) else {
        return;
    };
    crate::document_insights::observe(&mut insight, body_html);
    if read_document_insight(ctx, id).as_ref() != Some(&insight) {
        let _ = write_document_insight(ctx, id, &insight);
    }
}

pub(crate) fn document_insight_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    DOCUMENT_INSIGHT_LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("insight lock registry poisoned")
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// DET-PAP-176 / DET-PAP-377: selection, foreground routing and edit refresh
/// all converge on this one revision-checked, per-identity/document preparation
/// path, preserving any active Privacy Shield wrapping.
pub(crate) async fn prepare_document_insight(
    models: Arc<ModelRegistry>,
    ctx: Arc<crate::identities::IdentityRuntime>,
    id: &str,
) -> Option<String> {
    prepare_document_insight_with_client(None, models, ctx, id).await
}

pub(crate) async fn prepare_document_insight_with_client(
    turn_client: Option<Arc<dyn crate::llm::LlmClient>>,
    models: Arc<ModelRegistry>,
    ctx: Arc<crate::identities::IdentityRuntime>,
    id: &str,
) -> Option<String> {
    let path = document_insight_path(&ctx, id);
    let key = path.display().to_string();
    let lock = document_insight_lock(&key);
    let _preparation = lock.lock().await;

    // Recheck after joining: another selection/send/refresh may have completed
    // while this caller waited on the same single-flight gate.
    let publisher = crate::library_fs::publisher(&path).ok()?;
    {
        let _mutation = match &publisher {
            Some((_, gate)) => Some(gate.lock().await),
            None => None,
        };
        if publisher
            .as_ref()
            .is_some_and(|(library, _)| !library.permits_mutation())
        {
            return None;
        }
        if let Some(payload) = routing_document_insight(&ctx, id) {
            if let Some((library, _)) = &publisher {
                let library = library.clone();
                tokio::task::spawn_blocking(move || library.commit())
                    .await
                    .ok()?
                    .ok()?;
            }
            return Some(payload);
        }
    }

    let document = ctx.store.read(id).ok()?;
    if document.meta.immutable {
        return None;
    }

    // REQ-PAP-378 / DET-PAP-377: foreground turns supply their already-wrapped
    // client; standalone/background callers resolve the document's shield first
    // and abort before recording a cooldown or contacting OpenAI if not ready.
    let client = match turn_client {
        Some(client) => client,
        None => {
            let raw = models
                .snapshot()
                .into_iter()
                .find(|entry| entry.provider == "openai")
                .and_then(|entry| entry.client)?;
            if models.privacy_shield_dir().is_some()
                || crate::shield::store::effective(&ctx.profile_dir, id)
                    .map(|choice| choice != crate::shield::store::Choice::AsWritten)
                    .unwrap_or(true)
            {
                match crate::shield::for_turn(&ctx.profile_dir, id, "openai").await {
                    Ok(crate::shield::TurnShield::Off) => raw,
                    Ok(crate::shield::TurnShield::On(session)) => {
                        crate::shield::ShieldClient::wrap(raw, session)
                    }
                    Err(_) => return None,
                }
            } else {
                raw
            }
        }
    };

    let (visible, structure) = crate::document_insights::extract(&document.body_html);
    let (preparation, _) = crate::document_insights::preparation_projection(&document.body_html);

    // Failed and superseded calls can be tried again, but a burst of selection
    // and Send events cannot turn one document into repeated paid requests.
    let attempts = DOCUMENT_INSIGHT_ATTEMPTS.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let mut attempts = attempts.lock().expect("insight attempt lock poisoned");
        if attempts
            .get(&key)
            .is_some_and(|last| last.elapsed() < std::time::Duration::from_secs(120))
        {
            return None;
        }
        attempts.insert(key.clone(), std::time::Instant::now());
    }

    let draft = match client.summarize_document(&preparation, &structure).await {
        Ok(Some(draft)) => draft,
        Ok(None) => return None,
        Err(crate::llm::LlmError::Unavailable(message)) if message == crate::shield::NOT_READY => {
            attempts
                .lock()
                .expect("insight attempt lock poisoned")
                .remove(&key);
            return None;
        }
        Err(_) => return None,
    };
    // Provider latency is outside this revision-checked durable transaction.
    let _mutation = match &publisher {
        Some((_, gate)) => Some(gate.lock().await),
        None => None,
    };
    if publisher
        .as_ref()
        .is_some_and(|(library, _)| !library.permits_mutation())
    {
        return None;
    }
    let current = ctx.store.read(id).ok()?;
    if current.body_html != document.body_html {
        return None;
    }
    let insight = crate::document_insights::DocumentInsight {
        baseline_hash: crate::ledger::content_hash(document.body_html.as_bytes()),
        last_observed_body_hash: crate::ledger::content_hash(document.body_html.as_bytes()),
        baseline_visible_text: visible.clone(),
        last_observed_visible_text: visible.clone(),
        summary: draft.summary,
        kind: draft.kind,
        structural_complexity: draft.structural_complexity,
        likely_operations: draft.likely_operations,
        structure,
        accumulated_edit_bytes: 0,
        refresh_threshold_bytes: crate::document_insights::threshold(visible.len()),
        model: "gpt-5.6-luna".into(),
        created_at: crate::store::now_rfc3339(),
        usage: draft.usage,
    };
    write_document_insight(&ctx, id, &insight).ok()?;
    if let Some((library, _)) = &publisher {
        let library = library.clone();
        tokio::task::spawn_blocking(move || library.commit())
            .await
            .ok()?
            .ok()?;
    }
    // REQ-PAP-196 / DET-PAP-176: this map cools down failed paid attempts,
    // not successful baselines. Keeping a successful attempt here would make
    // threshold drift within two minutes look unavailable instead of starting
    // the one regeneration authorized by the accumulated edits.
    attempts
        .lock()
        .expect("insight attempt lock poisoned")
        .remove(&key);
    crate::document_insights::routing_payload(&insight)
}

pub(crate) fn schedule_document_insight(
    models: Arc<ModelRegistry>,
    ctx: Arc<crate::identities::IdentityRuntime>,
    id: String,
    activate: bool,
) {
    let path = document_insight_path(&ctx, &id);
    if !activate && !path.is_file() {
        return;
    }
    let key = path.display().to_string();
    let key_for_task = key.clone();
    let generation = NEXT_DOCUMENT_INSIGHT_TASK.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tasks = DOCUMENT_INSIGHT_TASKS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((_, previous)) = tasks
        .lock()
        .expect("insight task lock poisoned")
        .remove(&key)
    {
        previous.abort();
    }
    let cleanup = DocumentInsightTaskCleanup {
        key: key_for_task.clone(),
        generation,
    };
    let handle = tokio::spawn(async move {
        let _cleanup = cleanup;
        // DET-PAP-176: the clock only settles an already-eligible edit burst;
        // it never creates eligibility by itself.
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        if !activate && !document_insight_path(&ctx, &id).is_file() {
            return;
        }
        let _ = prepare_document_insight(models, ctx, &id).await;
    });
    tasks
        .lock()
        .expect("insight task lock poisoned")
        .insert(key, (generation, handle));
}

pub(crate) fn cancel_document_insight_task(path: &std::path::Path) {
    let key = path.display().to_string();
    if let Some(tasks) = DOCUMENT_INSIGHT_TASKS.get() {
        if let Some((_, task)) = tasks
            .lock()
            .expect("insight task lock poisoned")
            .remove(&key)
        {
            task.abort();
        }
    }
    if let Some(attempts) = DOCUMENT_INSIGHT_ATTEMPTS.get() {
        attempts
            .lock()
            .expect("insight attempt lock poisoned")
            .remove(&key);
    }
    if let Some(locks) = DOCUMENT_INSIGHT_LOCKS.get() {
        locks
            .lock()
            .expect("insight lock registry poisoned")
            .remove(&key);
    }
}

pub(crate) fn cancel_document_insight_tasks_under(directory: &std::path::Path) {
    let prefix = format!("{}{}", directory.display(), std::path::MAIN_SEPARATOR);
    if let Some(tasks) = DOCUMENT_INSIGHT_TASKS.get() {
        let mut tasks = tasks.lock().expect("insight task lock poisoned");
        let matching = tasks
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect::<Vec<_>>();
        for key in matching {
            if let Some((_, task)) = tasks.remove(&key) {
                task.abort();
            }
        }
    }
    if let Some(attempts) = DOCUMENT_INSIGHT_ATTEMPTS.get() {
        attempts
            .lock()
            .expect("insight attempt lock poisoned")
            .retain(|key, _| !key.starts_with(&prefix));
    }
    if let Some(locks) = DOCUMENT_INSIGHT_LOCKS.get() {
        locks
            .lock()
            .expect("insight lock registry poisoned")
            .retain(|key, _| !key.starts_with(&prefix));
    }
}

#[cfg(test)]
pub(crate) fn has_document_insight_task(path: &std::path::Path) -> bool {
    let key = path.display().to_string();
    DOCUMENT_INSIGHT_TASKS.get().is_some_and(|tasks| {
        tasks
            .lock()
            .expect("insight task lock poisoned")
            .contains_key(&key)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_runtime::{ProviderHost, ProviderPolicy};
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: another provider's turn no longer refreshes an existing
    // insight, or activates a new OpenAI insight without an OpenAI Automatic turn.
    #[tokio::test]
    async fn ut_pap_478_completion_refresh_and_activation_matrix() {
        let root = tempfile::tempdir().unwrap();
        let host = ProviderHost {
            identities: Arc::new(
                crate::identities::IdentityRegistry::start(
                    root.path(),
                    crate::identities::Transport::Disabled,
                )
                .await
                .unwrap(),
            ),
            models: Arc::new(ModelRegistry::fixed(vec![])),
        };
        let runtime = host.identities.current();
        for exists in [false, true] {
            for selected in [false, true] {
                for mode in ["automatic", "luna"] {
                    let id = format!("insight-{exists}-{selected}-{mode}");
                    let path = document_insight_path(&runtime, &id);
                    if exists {
                        crate::library_fs::create_dir_all(path.parent().unwrap()).unwrap();
                        crate::library_fs::write(&path, b"{}").unwrap();
                    }
                    super::super::application::Policy.after_turn(
                        host.clone(),
                        runtime.clone(),
                        id,
                        &crate::llm::TurnSelection {
                            mode: mode.into(),
                            reasoning_effort: None,
                        },
                        selected,
                    );
                    let scheduled = DOCUMENT_INSIGHT_TASKS.get().is_some_and(|tasks| {
                        tasks
                            .lock()
                            .unwrap()
                            .contains_key(&path.display().to_string())
                    });
                    assert_eq!(
                        scheduled,
                        exists || (selected && mode == "automatic"),
                        "exists={exists}, selected={selected}, mode={mode}"
                    );
                    cancel_document_insight_task(&path);
                }
            }
        }
    }

    struct RawLeakProbe {
        summarized: Mutex<Vec<String>>,
        routed: Mutex<Vec<crate::llm::TurnRouteRequest>>,
    }

    #[async_trait::async_trait]
    impl crate::llm::LlmClient for RawLeakProbe {
        fn name(&self) -> String {
            "openai-probe".into()
        }
        async fn chat_stream(
            &self,
            _req: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            unreachable!()
        }
        async fn summarize_document(
            &self,
            visible_text: &str,
            _structure: &crate::document_insights::Structure,
        ) -> Result<Option<crate::document_insights::InsightDraft>, crate::llm::LlmError> {
            self.summarized
                .lock()
                .unwrap()
                .push(visible_text.to_string());
            Ok(Some(crate::document_insights::InsightDraft {
                summary: "Agreement for [Person 1].".into(),
                kind: "letter".into(),
                structural_complexity: "low".into(),
                likely_operations: vec!["edit".into()],
                usage: None,
            }))
        }
        async fn resolve_turn(
            &self,
            request: crate::llm::TurnRouteRequest,
        ) -> Result<Option<crate::llm::ResolvedTurn>, crate::llm::LlmError> {
            self.routed.lock().unwrap().push(request);
            Ok(None)
        }
    }

    struct FixedDetector;

    #[async_trait::async_trait]
    impl crate::shield::Detector for FixedDetector {
        async fn detect(&self, _text: &str) -> Result<Vec<crate::shield::redact::Finding>, String> {
            Ok(vec![crate::shield::redact::Finding {
                span: "Ann Lee".into(),
                kind: crate::shield::table::Kind::Person,
            }])
        }
    }

    #[tokio::test]
    async fn ut_pap_905_openai_policy_and_background_insight_respect_shield() {
        let _guard = crate::shield::TEST_LOCK.lock().await;
        let root = tempfile::tempdir().unwrap();
        let unready_pin = root.path().join("unready-pin.json");
        std::fs::write(
            &unready_pin,
            serde_json::json!({
                "schema": 1,
                "repo": null,
                "revision": null,
                "filename": "absent-shield.gguf",
                "bytes": 64,
                "sha256": "0".repeat(64),
                "license": "Apache-2.0",
                "base": "test",
            })
            .to_string(),
        )
        .unwrap();
        struct ResetPin(Option<std::ffi::OsString>);
        impl Drop for ResetPin {
            fn drop(&mut self) {
                match &self.0 {
                    Some(prev) => std::env::set_var("PAPYRUS_SHIELD_TEST_PIN", prev),
                    None => std::env::remove_var("PAPYRUS_SHIELD_TEST_PIN"),
                }
            }
        }
        let _pin_guard = ResetPin(std::env::var_os("PAPYRUS_SHIELD_TEST_PIN"));
        std::env::set_var("PAPYRUS_SHIELD_TEST_PIN", &unready_pin);

        let raw_registry_probe = Arc::new(RawLeakProbe {
            summarized: Mutex::new(Vec::new()),
            routed: Mutex::new(Vec::new()),
        });
        let models = Arc::new(ModelRegistry::fixed(vec![
            crate::model_registry::ModelEntry {
                id: "openai-auto".into(),
                label: "OpenAI".into(),
                client: Some(raw_registry_probe.clone()),
                unavailable_reason: None,
                tool_loop: crate::config::ToolLoopConfig {
                    max_iterations: 10,
                    max_identical_calls: 3,
                    max_stale_reads: 6,
                    max_no_progress_writes: 3,
                    max_request_chars: 0,
                },
                file_upload: None,
                provider: "openai".into(),
                web_search: false,
                blurb: None,
            },
        ]));
        let host = ProviderHost {
            identities: Arc::new(
                crate::identities::IdentityRegistry::start(
                    root.path(),
                    crate::identities::Transport::Disabled,
                )
                .await
                .unwrap(),
            ),
            models: models.clone(),
        };
        let runtime = host.identities.current();
        let doc = runtime.store.create("Confidential", "plain", "").unwrap();
        runtime
            .store
            .update(
                &doc.id,
                None,
                Some("<p>Contract with Ann Lee.</p>"),
                "",
                None,
            )
            .unwrap();
        crate::shield::store::set_document_choice(
            &runtime.profile_dir,
            &doc.id,
            Some(crate::shield::store::Choice::ReplaceAll),
        )
        .unwrap();

        // 1. Standalone/background prepare_document_insight must NOT fall back to raw OpenAI when shield model is absent.
        let standalone = prepare_document_insight(models.clone(), runtime.clone(), &doc.id).await;
        assert!(standalone.is_none());
        assert!(
            raw_registry_probe.summarized.lock().unwrap().is_empty(),
            "background insight must not contact OpenAI when Privacy Shield is not ready"
        );

        // 2. Foreground OpenAiPolicy::prepare uses the already-wrapped ShieldClient, never the raw ModelRegistry client.
        let turn_probe = Arc::new(RawLeakProbe {
            summarized: Mutex::new(Vec::new()),
            routed: Mutex::new(Vec::new()),
        });
        let session = Arc::new(
            crate::shield::Session::open(
                &runtime.profile_dir,
                &doc.id,
                crate::shield::store::Choice::ReplaceAll,
                Arc::new(FixedDetector),
                "openai",
            )
            .unwrap(),
        );
        let wrapped = crate::shield::ShieldClient::wrap(turn_probe.clone(), session);
        super::super::application::Policy
            .prepare(
                wrapped,
                crate::provider_runtime::Preparation {
                    host,
                    runtime: runtime.clone(),
                    document_id: doc.id.clone(),
                    document_body: "<p>Contract with Ann Lee.</p>".into(),
                    request: crate::llm::TurnRouteRequest {
                        instruction: "Review Ann Lee's clause.".into(),
                        selection: crate::llm::TurnSelection {
                            mode: "automatic".into(),
                            reasoning_effort: None,
                        },
                        insight: None,
                        document_context: None,
                        source_context: None,
                        visible_history: Vec::new(),
                        scope: None,
                        available_tools: Vec::new(),
                    },
                },
            )
            .await
            .unwrap();
        assert!(
            raw_registry_probe.summarized.lock().unwrap().is_empty(),
            "Policy::prepare must not unwrap the unshielded ModelRegistry client"
        );
        let seen_summary = &turn_probe.summarized.lock().unwrap()[0];
        assert!(
            !seen_summary.contains("Ann Lee") && seen_summary.contains("[Person 1]"),
            "OpenAI summarize_document leaked PII: {seen_summary}"
        );
        let routed = &turn_probe.routed.lock().unwrap()[0];
        let combined = format!(
            "{} {:?} {:?}",
            routed.instruction, routed.insight, routed.document_context
        );
        assert!(
            !combined.contains("Ann Lee") && combined.contains("[Person 1]"),
            "OpenAI resolve_turn leaked PII: {combined}"
        );
    }
}
