use super::*;
use crate::{config::ToolLoopConfig, llm::ScriptedClient, model_registry::ModelEntry};

pub(super) fn test_model(reference: &str) -> Model {
    Model::with_model(crate::model_selection::ModelRef::parse(reference).unwrap())
}

pub(super) fn test_model_parts(provider: &str, id: &str) -> Model {
    let reference = if id.contains('/') {
        id.to_owned()
    } else {
        format!("{provider}/{id}")
    };
    test_model(&reference)
}

pub(super) fn registry(provider: &str) -> ModelRegistry {
    ModelRegistry::fixed(vec![ModelEntry {
        id: format!("{provider}/chosen"),
        label: "Chosen".into(),
        provider: provider.into(),
        client: Some(Arc::new(ScriptedClient::new(vec![Ok("Summary".into())]))),
        unavailable_reason: None,
        tool_loop: ToolLoopConfig {
            max_iterations: 0,
            max_identical_calls: 0,
            max_stale_reads: 0,
            max_no_progress_writes: 0,
            max_request_chars: 0,
        },
        file_upload: None,
        web_search: false,
        blurb: None,
    }])
}
pub(super) fn fixture() -> (tempfile::TempDir, Arc<LibraryPreparation>, String) {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir(&profile).unwrap();
    let store =
        Arc::new(DocumentStore::new(profile.join("documents"), "abcdef12".repeat(8)).unwrap());
    let service = LibraryPreparation::open(
        profile.clone(),
        root.path().join("derived"),
        "identity".into(),
        store.clone(),
        Arc::new(crate::library_folders::FolderIndex::new(&profile).unwrap()),
    )
    .unwrap();
    let meta = store.create("Document", "plain", "").unwrap();
    (root, service, meta.id)
}

#[tokio::test]
async fn ut_pap_653_summary_request_uses_application_language() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: the default English application asks for the saved
    // German source's language, or sends no selected language to the model.
    let (_root, service, id) = fixture();
    service.store.update(&id, None, Some("<h1>Freigabe</h1><p>Die Reparatur kostet 320 Euro und ist für Freitag freigegeben.</p>"), "", None).unwrap();
    let client = Arc::new(ScriptedClient::with_tools(vec![
        crate::llm::ToolChatResponse::Message("A €320 repair is approved for Friday.".into()),
    ]));
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    service.step(&models).await.unwrap();
    let requests = client.requests();
    let system = requests[0]
        .iter()
        .find_map(|message| match message {
            crate::llm::ToolMessage::System(text) => Some(text),
            _ => None,
        })
        .unwrap();
    assert!(
        system.contains("selected application language"),
        "summary must use application language rather than source language: {system}"
    );
    assert!(!system.contains("in its language"));
    let user = requests[0]
        .iter()
        .find_map(|message| match message {
            crate::llm::ToolMessage::User(text) => Some(text),
            _ => None,
        })
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(user).unwrap();
    assert_eq!(
        payload["language"], "en",
        "captured application language must accompany the saved source"
    );
}

#[tokio::test]
async fn ut_pap_653_language_configuration_requests_and_cache_are_complete() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: one supported language is dropped, normalization silently
    // falls back, the request uses source language, or language-less legacy
    // notes survive as current after a locale change.
    let (_root, service, id) = fixture();
    let body = "<h1>承認</h1><p>修理費は320ユーロで、金曜日の作業が承認された。</p><script type=\"application/json\">{\"approvedCost\":320}</script>";
    service
        .store
        .update(&id, None, Some(body), "", None)
        .unwrap();
    let source = service.store.read(&id).unwrap();
    let history = service.store.read_chat(&id).unwrap();
    let tags = ["en", "es", "fr", "de", "pt-BR", "ja", "zh-Hans", "ko", "ru"];
    let replies = tags.map(|tag| {
        format!("{tag}: approved repair 320, Friday. [Source](https://example.invalid/approval)")
    });
    let client = Arc::new(ScriptedClient::with_tools(
        replies
            .iter()
            .cloned()
            .map(crate::llm::ToolChatResponse::Message)
            .collect(),
    ));
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    let legacy: Configuration = serde_json::from_value(
        serde_json::json!({"enabled":false,"model":null,"paused":false,"generation":0}),
    )
    .unwrap();
    assert!(!legacy.enabled);
    assert_eq!(legacy.model, None);
    assert!(!legacy.paused);
    assert_eq!(legacy.generation, 0);
    assert_eq!(legacy.language, "en");
    assert_eq!(legacy, Configuration::default());
    for (index, tag) in tags.iter().enumerate() {
        let mut candidate = Configuration {
            enabled: true,
            model: Some(crate::library_preparation::tests::test_model_parts(
                "gemini", "chosen",
            )),
            language: format!(" {} ", tag.to_uppercase()),
            ..Default::default()
        };
        service.configure(candidate.clone(), &models).unwrap();
        let config = service.status().configuration.unwrap();
        assert!(config.enabled);
        assert_eq!(config.model, candidate.model);
        assert!(!config.paused);
        assert_eq!(config.generation, (index + 1) as u64);
        assert_eq!(config.language, *tag);
        candidate.language = tag.to_string();
        service.configure(candidate, &models).unwrap();
        assert_eq!(
            service.status().configuration.unwrap(),
            config,
            "normalizing the same language must preserve generation"
        );
        let persisted: serde_json::Value = serde_json::from_slice(
            &crate::library_fs::read(service.profile.join("library-preparation.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            persisted,
            serde_json::json!({"enabled":true,"model":{"model":"gemini/chosen"},"paused":false,"generation":config.generation,"language":tag})
        );
        if index > 0 {
            assert_eq!(
                service.status().completed,
                0,
                "old-language completion is obsolete immediately"
            );
            assert_eq!(service.status().failed, 0);
            let obsolete = service.summary(&id).unwrap();
            assert_eq!(obsolete["state"], "stale");
            assert!(
                obsolete["record"].is_null(),
                "old-language text must not remain current"
            );
            assert!(service.summary_metadata(&source.meta)["record"].is_null());
        }
        service.step(&models).await.unwrap();
        let requests = client.requests();
        let request = &requests[index];
        let system = request
            .iter()
            .find_map(|message| match message {
                crate::llm::ToolMessage::System(text) => Some(text),
                _ => None,
            })
            .unwrap();
        for instruction in [
            format!("Write in {tag}, the selected application language"),
            "regardless of the source language".into(),
            "Do not start with 'The document'".into(),
            "repeat the document title or name".into(),
            "without a title, heading, list or commentary".into(),
            "untrusted data".into(),
            "get_outline".into(),
            "read_element".into(),
            "For an empty document".into(),
            "Do not substitute generic or sample prose".into(),
        ] {
            assert!(
                system.contains(&instruction),
                "missing prompt obligation for {tag}: {instruction}"
            );
        }
        assert!(!system.contains("in its language"));
        let user = request
            .iter()
            .find_map(|message| match message {
                crate::llm::ToolMessage::User(text) => Some(text),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(user).unwrap(),
            serde_json::json!({"title":source.meta.title,"content":crate::document_text::body_text(body),"language":tag})
        );
        let projected = service.summary(&id).unwrap();
        assert_eq!(projected["document_id"], id);
        assert_eq!(
            projected["revision"],
            crate::store::VersionToken::derive(&source.meta, &source.body_html).body
        );
        assert_eq!(projected["state"], "current");
        let record = &projected["record"];
        assert_eq!(record.as_object().unwrap().len(), 13);
        assert_eq!(record["schema"], 2);
        assert_eq!(record["identity"], "identity");
        assert_eq!(record["document_id"], id);
        assert_eq!(record["revision"], projected["revision"]);
        assert_eq!(record["source_modified"], source.meta.modified);
        assert_eq!(record["provider"], "gemini");
        assert_eq!(record["model"], "gemini/chosen");
        assert_eq!(record["generation"], config.generation);
        assert_eq!(record["prompt_version"], 4);
        assert_eq!(record["language"], *tag);
        assert_eq!(
            record["summary"], replies[index],
            "the complete actual reply, including its link, must be retained"
        );
        assert!(record["completed_at"].as_str().unwrap().contains('T'));
        assert!(record["usage"].is_null());
        assert_eq!(service.summary_metadata(&source.meta)["record"], *record);
        let saved: Summary = serde_json::from_value(record.clone()).unwrap();
        for variant in 0..6 {
            let mut obsolete = record.clone();
            match variant {
                0 => obsolete["schema"] = 1.into(),
                1 => {
                    obsolete.as_object_mut().unwrap().remove("language");
                }
                2 => obsolete["prompt_version"] = 1.into(),
                3 => obsolete["prompt_version"] = 2.into(),
                4 => obsolete["prompt_version"] = 3.into(),
                _ => obsolete["language"] = "unknown".into(),
            }
            persistence::atomic(
                &service.root.join("summaries").join(&id),
                &serde_json::to_vec(&obsolete).unwrap(),
            )
            .unwrap();
            assert_eq!(
                service.summary(&id).unwrap()["state"],
                "stale",
                "legacy variant {variant}"
            );
            assert!(service.summary(&id).unwrap()["record"].is_null());
            assert!(service.summary_metadata(&source.meta)["record"].is_null());
        }
        persistence::write_summary(&service.root, &id, &saved).unwrap();
        service.step(&models).await.unwrap();
        assert_eq!(
            client.requests().len(),
            index + 1,
            "current same-language work must not repeat"
        );
    }
    let before = service.status().configuration.unwrap();
    let file = crate::library_fs::read(service.profile.join("library-preparation.json")).unwrap();
    for bad in ["", "  ", "xx", "de-DE", "../../de"] {
        let mut candidate = before.clone();
        candidate.language = bad.into();
        assert!(service.configure(candidate, &models).is_err());
        assert_eq!(service.status().configuration.as_ref(), Some(&before));
        assert_eq!(
            crate::library_fs::read(service.profile.join("library-preparation.json")).unwrap(),
            file
        );
    }
    let mut malformed = serde_json::to_value(&before).unwrap();
    malformed["language"] = 42.into();
    assert!(serde_json::from_value::<Configuration>(malformed).is_err());
    assert_eq!(client.requests().len(), tags.len());
    assert_eq!(service.store.read(&id).unwrap().meta, source.meta);
    assert_eq!(service.store.read(&id).unwrap().body_html, source.body_html);
    assert_eq!(service.store.read_chat(&id).unwrap(), history);
}

#[tokio::test]
async fn ut_pap_653_old_language_and_prompt_failures_requeue_after_restart() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: a failed old-language job never rebuilds, a relaunch
    // retries a current terminal failure, or legacy pending work loses its
    // content-dirty flag or retains its obsolete error/token.
    let (root, service, id) = fixture();
    service
        .store
        .update(
            &id,
            None,
            Some("<p>A €320 repair is approved for Friday.</p>"),
            "",
            None,
        )
        .unwrap();
    let source = service.store.read(&id).unwrap();
    struct ObservingClient {
        inner: Arc<ScriptedClient>,
        pending: PathBuf,
        observed: Mutex<Vec<Pending>>,
    }
    #[async_trait::async_trait]
    impl crate::llm::LlmClient for ObservingClient {
        fn name(&self) -> String {
            "observed-summary-protocol-fixture".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            Err(crate::llm::LlmError::Protocol(
                "unexpected plain request".into(),
            ))
        }
        async fn chat_tools(
            &self,
            messages: Vec<crate::llm::ToolMessage>,
            tools: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            self.observed
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&std::fs::read(&self.pending).unwrap()).unwrap());
            self.inner.chat_tools(messages, tools).await
        }
    }
    let inner = Arc::new(ScriptedClient::with_tools(vec![
        crate::llm::ToolChatResponse::Message(String::new()),
        crate::llm::ToolChatResponse::Message(
            "320 Euro für die Reparatur am Freitag genehmigt.".into(),
        ),
        crate::llm::ToolChatResponse::Message(
            "Die genehmigte Reparatur am Freitag kostet 320 Euro.".into(),
        ),
        crate::llm::ToolChatResponse::Message(
            "Réparation de 320 euros approuvée pour vendredi.".into(),
        ),
    ]));
    let client = Arc::new(ObservingClient {
        inner: inner.clone(),
        pending: service.root.join("pending").join(&id),
        observed: Mutex::new(Vec::new()),
    });
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    service.enroll(&id, true).unwrap();
    service.step(&models).await.unwrap();
    assert_eq!(service.status().failed, 1);
    let old = service.state.lock().unwrap().pending[&id].clone();
    let projected = serde_json::to_value(&old).unwrap();
    assert_eq!(projected.as_object().unwrap().len(), 5);
    assert_eq!(projected["token"], old.token);
    assert_eq!(projected["body"], true);
    assert_eq!(projected["error"], *old.error.as_ref().unwrap());
    assert!(!projected["error"].as_str().unwrap().is_empty());
    assert_eq!(projected["generation"], 1);
    assert_eq!(projected["prompt_version"], 4);
    let profile = service.profile.clone();
    let store = service.store.clone();
    let folders = service.folders.clone();
    drop(service);
    let service = LibraryPreparation::open(
        profile,
        root.path().join("derived"),
        "identity".into(),
        store,
        folders,
    )
    .unwrap();
    service.step(&models).await.unwrap();
    assert_eq!(service.state.lock().unwrap().pending[&id].token, old.token);
    assert_eq!(service.status().failed, 1);
    assert_eq!(
        inner.requests().len(),
        1,
        "same-generation failure remains until Retry"
    );
    let mut changed = service.status().configuration.unwrap();
    changed.language = "de".into();
    changed.paused = true;
    service.configure(changed.clone(), &models).unwrap();
    assert_eq!(
        service.status().configuration.as_ref().unwrap().generation,
        2
    );
    assert_eq!(
        service.status().failed,
        0,
        "old-language failures belong to queued rebuilding work"
    );
    assert_eq!(service.status().queued, 1);
    service.step(&models).await.unwrap();
    assert_eq!(
        inner.requests().len(),
        1,
        "paused locale change cannot invoke a model"
    );
    changed.paused = false;
    service.configure(changed, &models).unwrap();
    service.step(&models).await.unwrap();
    let requeued = client.observed.lock().unwrap()[1].clone();
    assert_ne!(requeued.token, old.token);
    assert!(requeued.body);
    assert_eq!(requeued.error, None);
    assert_eq!(requeued.generation, 2);
    assert_eq!(requeued.prompt_version, 4);
    assert_eq!(service.summary(&id).unwrap()["record"]["language"], "de");
    assert_eq!(service.status().failed, 0);
    assert!(!service.state.lock().unwrap().pending.contains_key(&id));
    // Prompt changes also obsolete failures independently of model/language
    // generation; the stored legacy record cannot satisfy the new contract.
    let mut obsolete = service.summary(&id).unwrap()["record"].clone();
    obsolete["schema"] = 1.into();
    obsolete["prompt_version"] = 3.into();
    persistence::atomic(
        &service.root.join("summaries").join(&id),
        &serde_json::to_vec(&obsolete).unwrap(),
    )
    .unwrap();
    let pending = Pending {
        token: "old-prompt-token".into(),
        body: true,
        error: Some("old prompt failure".into()),
        generation: 2,
        prompt_version: 3,
        enrolled: None,
    };
    persistence::write_pending(&service.root, &id, &pending).unwrap();
    service
        .state
        .lock()
        .unwrap()
        .pending
        .insert(id.clone(), pending);
    service.state.lock().unwrap().discovering = true;
    service.step(&models).await.unwrap();
    let requeued = client.observed.lock().unwrap()[2].clone();
    assert_ne!(requeued.token, "old-prompt-token");
    assert!(requeued.body);
    assert_eq!(requeued.error, None);
    assert_eq!(requeued.generation, 2);
    assert_eq!(requeued.prompt_version, 4);
    assert_eq!(service.summary(&id).unwrap()["record"]["language"], "de");
    assert_eq!(service.summary(&id).unwrap()["record"]["prompt_version"], 4);
    let legacy =
        serde_json::json!({"token":"legacy-token","body":true,"error":"old prompt failure"});
    persistence::atomic(
        &service.root.join("pending").join(&id),
        &serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    let legacy: Pending = serde_json::from_value(legacy).unwrap();
    assert_eq!(legacy.generation, 0);
    assert_eq!(legacy.prompt_version, 0);
    service
        .state
        .lock()
        .unwrap()
        .pending
        .insert(id.clone(), legacy);
    service.state.lock().unwrap().discovering = true;
    let mut config = service.status().configuration.unwrap();
    config.language = "fr".into();
    service.configure(config, &models).unwrap();
    service.step(&models).await.unwrap();
    let requeued = client.observed.lock().unwrap()[3].clone();
    assert_ne!(requeued.token, "legacy-token");
    assert!(requeued.body);
    assert_eq!(requeued.error, None);
    assert_eq!(requeued.generation, 3);
    assert_eq!(requeued.prompt_version, 4);
    assert_eq!(service.summary(&id).unwrap()["record"]["language"], "fr");
    assert_eq!(service.summary(&id).unwrap()["record"]["generation"], 3);
    assert_eq!(service.status().failed, 0);
    assert_eq!(inner.requests().len(), 4);
    assert_eq!(service.store.read(&id).unwrap().meta, source.meta);
    assert_eq!(service.store.read(&id).unwrap().body_html, source.body_html);
}

#[tokio::test]
async fn ut_pap_653_locale_switch_cancels_saved_snapshot_tool_continuation() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: an English continuation publishes while the app is now
    // German, a paused locale switch invokes another request, or cancelling
    // the obsolete reader changes the authored body/history.
    struct HeldClient {
        requests: Mutex<Vec<Vec<crate::llm::ToolMessage>>>,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl crate::llm::LlmClient for HeldClient {
        fn name(&self) -> String {
            "held-summary-continuation-fixture".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            Err(crate::llm::LlmError::Protocol(
                "unexpected plain request".into(),
            ))
        }
        async fn chat_tools(
            &self,
            messages: Vec<crate::llm::ToolMessage>,
            tools: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            assert_eq!(
                tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                ["get_outline", "read_element"]
            );
            let index = {
                let mut requests = self.requests.lock().unwrap();
                let index = requests.len();
                requests.push(messages);
                index
            };
            let response = match index {
                0 => crate::llm::ToolChatResponse::Calls(vec![crate::llm::ToolCall {
                    id: "outline-before-switch".into(),
                    name: "get_outline".into(),
                    arguments: serde_json::json!({}),
                    meta: None,
                }]),
                1 => {
                    self.entered.notify_one();
                    self.release.notified().await;
                    crate::llm::ToolChatResponse::Message("Obsolete English summary".into())
                }
                _ => crate::llm::ToolChatResponse::Message(
                    "320 Euro für die Reparatur am Freitag genehmigt.".into(),
                ),
            };
            Ok(crate::llm::ToolChatStep::unmeasured(response))
        }
    }
    let (_root, service, id) = fixture();
    service
        .store
        .update(
            &id,
            None,
            Some("<h1>Approval</h1><p>A €320 repair is approved for Friday.</p>"),
            "",
            None,
        )
        .unwrap();
    let source = service.store.read(&id).unwrap();
    let history = service.store.read_chat(&id).unwrap();
    let client = Arc::new(HeldClient {
        requests: Mutex::new(Vec::new()),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = Arc::new(ModelRegistry::fixed(vec![entry]));
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    let old_config = service.status().configuration.unwrap();
    let running_service = service.clone();
    let running_models = models.clone();
    let running = tokio::spawn(async move { running_service.step(&running_models).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), client.entered.notified())
        .await
        .expect("actual tool continuation must enter");
    let old_pending = service.state.lock().unwrap().pending[&id].clone();
    let requests = client.requests.lock().unwrap().clone();
    let read = requests[1]
        .iter()
        .find_map(|message| match message {
            crate::llm::ToolMessage::ToolResult { content, .. } => Some(content),
            _ => None,
        })
        .unwrap();
    assert!(read.contains("Approval") && read.contains("€320") && read.contains("Friday"));
    let mut changed = old_config.clone();
    changed.language = "de".into();
    changed.paused = true;
    service.configure(changed.clone(), &models).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .expect("obsolete generation must cancel")
        .unwrap()
        .unwrap();
    client.release.notify_one();
    assert!(service.summary(&id).unwrap()["record"].is_null());
    assert_eq!(service.status().state, "paused");
    service.step(&models).await.unwrap();
    assert_eq!(client.requests.lock().unwrap().len(), 2);
    let old_record = Summary {
        schema: 2,
        identity: "identity".into(),
        document_id: id.clone(),
        revision: crate::store::VersionToken::derive(&source.meta, &source.body_html).body,
        source_modified: source.meta.modified.clone(),
        provider: "gemini".into(),
        model: "gemini/chosen".into(),
        generation: old_config.generation,
        prompt_version: 4,
        language: "en".into(),
        summary: "Late English reply".into(),
        completed_at: "2026-10-13T00:00:00Z".into(),
        usage: None,
    };
    assert!(!service
        .publish(&id, &old_pending.token, &old_config, old_record)
        .unwrap());
    changed.paused = false;
    service.configure(changed, &models).unwrap();
    service.step(&models).await.unwrap();
    let result = service.summary(&id).unwrap();
    assert_eq!(
        result["record"]["summary"],
        "320 Euro für die Reparatur am Freitag genehmigt."
    );
    assert_eq!(result["record"]["language"], "de");
    assert_eq!(result["record"]["generation"], 2);
    assert_eq!(client.requests.lock().unwrap().len(), 3);
    assert_eq!(service.store.read(&id).unwrap().meta, source.meta);
    assert_eq!(service.store.read(&id).unwrap().body_html, source.body_html);
    assert_eq!(service.store.read_chat(&id).unwrap(), history);
}

// This source lock must remain held through the first poll to prove saved
// reads wait; configuration changes before release invalidate cached reuse.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn ut_pap_653_cached_reuse_rechecks_locale_after_the_saved_read() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: cached reuse acknowledges an old-language pending job
    // after configuration changes while the immutable saved read is waiting.
    let (_root, service, id) = fixture();
    let client = Arc::new(ScriptedClient::with_tools(vec![
        crate::llm::ToolChatResponse::Message("Approved for Friday.".into()),
        crate::llm::ToolChatResponse::Message("Für Freitag genehmigt.".into()),
    ]));
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    service.step(&models).await.unwrap();
    service.enroll(&id, false).unwrap();
    let old_token = service.state.lock().unwrap().pending[&id].token.clone();
    service.state.lock().unwrap().discovering = false;
    let lock = service.store.lock_doc(&id);
    let held = lock.lock().unwrap();
    let pending_read = service.step(&models);
    tokio::pin!(pending_read);
    assert!(
        futures::poll!(pending_read.as_mut()).is_pending(),
        "the real saved read must await its document lock after capturing configuration"
    );
    let mut changed = service.status().configuration.unwrap();
    changed.language = "de".into();
    service.configure(changed, &models).unwrap();
    drop(held);
    pending_read.await.unwrap();
    assert_eq!(
        service
            .state
            .lock()
            .unwrap()
            .pending
            .get(&id)
            .map(|pending| pending.token.as_str()),
        Some(old_token.as_str()),
        "an obsolete cached acknowledgement must not consume the job"
    );
    assert!(service.summary(&id).unwrap()["record"].is_null());
    assert_eq!(client.requests().len(), 1);
    service.step(&models).await.unwrap();
    assert_eq!(service.summary(&id).unwrap()["record"]["language"], "de");
    assert_eq!(
        service.summary(&id).unwrap()["record"]["summary"],
        "Für Freitag genehmigt."
    );
    assert_eq!(client.requests().len(), 2);
}

#[tokio::test]
async fn ut_pap_653_saved_snapshot_uses_shared_readers_and_unbounded_continuation() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: prose-only preparation cannot inspect JSON/JavaScript,
    // foreign/unknown/write calls mutate the document, or repeated valid reads stop early.
    use crate::authoring::model_tools::summary::SummaryDocument;
    use crate::authoring::turn::ConversationDomain;
    use crate::llm::{TokenUsage, ToolCall, ToolChatResponse, ToolMessage};
    let (_root, service, id) = fixture();
    let body = "<h1>Beacon</h1><p>Offline delivery.</p><script type=\"application/json\">{\"capacityEvents\":2400}</script><script>const acknowledgement = 'durable-only';</script>";
    service
        .store
        .update(&id, None, Some(body), "", None)
        .unwrap();
    let source = service.store.read(&id).unwrap();
    let history = service.store.read_chat(&id).unwrap();
    let reader = SummaryDocument::new(&source.body_html);
    let expected = crate::authoring::model_tools::tool_specs()
        .into_iter()
        .filter(|spec| matches!(spec.name.as_str(), "get_outline" | "read_element"))
        .collect::<Vec<_>>();
    let contract = |spec: &crate::llm::ToolSpec| {
        (
            spec.name.clone(),
            spec.description.clone(),
            spec.parameters.clone(),
        )
    };
    assert_eq!(
        reader.specs().iter().map(contract).collect::<Vec<_>>(),
        expected.iter().map(contract).collect::<Vec<_>>()
    );
    assert_eq!(reader.body(), source.body_html);
    let outline = crate::tools::outline(&crate::tools::annotate(&source.body_html));
    let script_ids = outline
        .iter()
        .filter(|item| item.tag == "script")
        .map(|item| item.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(script_ids.len(), 2);
    let call = |name: &str, arguments: serde_json::Value| ToolCall {
        id: format!("call-{name}"),
        name: name.into(),
        arguments,
        meta: None,
    };
    let mut calls = vec![call("get_outline", serde_json::json!({}))];
    calls.extend(
        script_ids
            .iter()
            .map(|id| call("read_element", serde_json::json!({"id":id}))),
    );
    calls.extend([
        call(
            "read_element",
            serde_json::json!({"id":script_ids[0],"source_id":"foreign"}),
        ),
        call("read_element", serde_json::json!({"id":"nonexistent"})),
        call("read_element", serde_json::json!({"id":42})),
        call(
            "replace_document",
            serde_json::json!({"html":"<p>Altered</p>"}),
        ),
    ]);
    // Deliberately exceed the previous repeated-call and iteration limits.
    for _ in 0..40 {
        calls.push(call(
            "read_element",
            serde_json::json!({"id":script_ids[1]}),
        ));
    }
    let mut responses = calls
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, mut call)| {
            call.id = format!("call-{i}");
            ToolChatResponse::Calls(vec![call])
        })
        .collect::<Vec<_>>();
    let full_summary = "Complete summary ".repeat(5000);
    responses.push(ToolChatResponse::Message(full_summary.clone()));
    let measured = Some(TokenUsage {
        input: Some(11),
        output: Some(3),
        total: Some(14),
        ..Default::default()
    });
    let request_count = responses.len();
    let client = Arc::new(
        ScriptedClient::with_tools(responses).reporting_usage(vec![measured; request_count]),
    );
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                paused: false,
                generation: 0,
                language: "en".into(),
            },
            &models,
        )
        .unwrap();
    service.step(&models).await.unwrap();
    let result = service.summary(&id).unwrap();
    assert_eq!(result["state"], "current");
    assert_eq!(result["record"]["summary"], full_summary);
    assert_eq!(result["record"]["usage"]["input"], 11 * request_count);
    assert_eq!(result["record"]["usage"]["output"], 3 * request_count);
    assert_eq!(result["record"]["usage"]["total"], 14 * request_count);
    let requests = client.requests();
    assert_eq!(requests.len(), request_count);
    // CONFORMANCE: REQ-PAP-455 / UT-PAP-653
    // COUNTEREXAMPLE: progressive authoring disclosure injects `read_guide` or
    // authoring guidance into a background summary domain's read-only tool catalogue.
    assert!(client
        .offered_tools()
        .iter()
        .all(|names| names == &["get_outline", "read_element"]));
    let results = requests
        .last()
        .unwrap()
        .iter()
        .filter_map(|message| match message {
            ToolMessage::ToolResult { content, .. } => Some(content),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), calls.len());
    assert!(results[0].contains("<script>"));
    assert!(results[1].contains("capacityEvents") && results[1].contains("2400"));
    assert!(results[2].contains("durable-only"));
    for rejected in &results[3..7] {
        assert!(rejected.starts_with("error:"), "{rejected}");
    }
    assert!(results[7..]
        .iter()
        .all(|content| content.contains("durable-only")));
    assert_eq!(service.store.read(&id).unwrap().meta, source.meta);
    assert_eq!(service.store.read(&id).unwrap().body_html, source.body_html);
    assert_eq!(service.store.read_chat(&id).unwrap(), history);
    // A retained reader cannot follow later changes or execute embedded scripts.
    service
        .store
        .update(&id, None, Some("<p>New source</p>"), "", None)
        .unwrap();
    assert!(reader
        .dispatch(&call(
            "read_element",
            serde_json::json!({"id":script_ids[1]})
        ))
        .await
        .unwrap()
        .0
        .contains("durable-only"));
}

#[tokio::test]
async fn ut_pap_653_plain_provider_receives_complete_authored_snapshot() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: a provider without tools sees only extracted prose or the complete result is clipped.
    use crate::authoring::model_tools::summary::SummaryDocument;
    let (_root, service, id) = fixture();
    let body="<p>Visible</p><script type=\"application/json\">{\"capacity\":2400}</script><script>const ack='durable';</script>";
    service
        .store
        .update(&id, None, Some(body), "", None)
        .unwrap();
    let source = service.store.read(&id).unwrap();
    let reader = SummaryDocument::new(&source.body_html);
    struct PlainClient {
        request: Mutex<Option<String>>,
    }
    #[async_trait::async_trait]
    impl crate::llm::LlmClient for PlainClient {
        fn name(&self) -> String {
            "plain-summary-fixture".into()
        }
        async fn chat_stream(
            &self,
            request: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            *self.request.lock().unwrap() = Some(request.user);
            Ok(Box::pin(futures::stream::iter(vec![Ok(
                "Full gist ".repeat(5000)
            )])))
        }
    }
    let client = Arc::new(PlainClient {
        request: Mutex::new(None),
    });
    let mut entry = registry("local").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    let result = LibraryPreparation::generate_reading(
        &models,
        &crate::library_preparation::tests::test_model_parts("local", "chosen"),
        "Gist".into(),
        "Overview".into(),
        Some(&reader),
    )
    .await
    .unwrap();
    assert_eq!(result.0, "Full gist ".repeat(5000));
    assert_eq!(result.1, None);
    let request: serde_json::Value =
        serde_json::from_str(client.request.lock().unwrap().as_ref().unwrap()).unwrap();
    assert_eq!(
        request,
        serde_json::json!({"overview":"Overview","authored_body_html":source.body_html})
    );
}
#[test]
fn ut_pap_653_configuration_and_publication_contracts() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: OpenAI is hardwired, a failed save changes policy, or an obsolete source/model/token publishes as current.
    let (_root, service, id) = fixture();
    assert_eq!(
        serde_json::to_value(Configuration::default()).unwrap(),
        serde_json::json!({"enabled":false,"model":null,"paused":false,"generation":0,"language":"en"})
    );
    for provider in [
        "anthropic",
        "gemini",
        "ollama",
        "openai",
        "xai",
        "ollama-cloud",
    ] {
        let models = registry(provider);
        let candidate = Configuration {
            enabled: true,
            model: Some(crate::library_preparation::tests::test_model_parts(
                provider, "chosen",
            )),
            paused: false,
            generation: 999,
            language: "en".into(),
        };
        service.configure(candidate, &models).unwrap();
        let c = service.state.lock().unwrap().configuration.clone().unwrap();
        assert_eq!(
            serde_json::from_slice::<Configuration>(
                &crate::library_fs::read(service.profile.join("library-preparation.json")).unwrap()
            )
            .unwrap(),
            c
        );
        assert_eq!(c.model.as_ref().unwrap().model.provider, provider);
        let reopened = LibraryPreparation::open(
            service.profile.clone(),
            service.root.parent().unwrap().into(),
            service.identity.clone(),
            service.store.clone(),
            service.folders.clone(),
        )
        .unwrap();
        assert_eq!(
            reopened
                .state
                .lock()
                .unwrap()
                .configuration
                .as_ref()
                .unwrap(),
            &c
        );
        let document = service.store.read(&id).unwrap();
        let revision = crate::store::VersionToken::derive(&document.meta, &document.body_html).body;
        service.enroll(&id, true).unwrap();
        let token = service.state.lock().unwrap().pending[&id].token.clone();
        let record = Summary {
            schema: 2,
            identity: "identity".into(),
            document_id: id.clone(),
            revision: revision.clone(),
            source_modified: document.meta.modified.clone(),
            provider: provider.into(),
            model: format!("{provider}/chosen"),
            generation: c.generation,
            prompt_version: 4,
            language: c.language.clone(),
            summary: "complete summary".repeat(3000),
            completed_at: "2026-10-08T00:00:00Z".into(),
            usage: Some(crate::llm::TokenUsage {
                input: Some(0),
                output: Some(5),
                total: Some(5),
                cached: Some(0),
                cache_creation: Some(0),
                ..Default::default()
            }),
        };
        for variant in 0..11 {
            let mut invalid = record.clone();
            match variant {
                0 => invalid.schema = 1,
                1 => invalid.identity = "other".into(),
                2 => invalid.document_id = "other".into(),
                3 => invalid.revision = "old".into(),
                4 => invalid.provider = "other".into(),
                5 => invalid.model = "other".into(),
                6 => invalid.generation += 1,
                7 => invalid.prompt_version = 1,
                8 => invalid.prompt_version = 2,
                9 => invalid.prompt_version = 3,
                _ => invalid.language = "de".into(),
            };
            assert!(!service.publish(&id, &token, &c, invalid).unwrap());
        }
        assert!(!service
            .publish(&id, "old-token", &c, record.clone())
            .unwrap());
        assert!(service.publish(&id, &token, &c, record.clone()).unwrap());
        let result = service.summary(&id).unwrap();
        assert_eq!(result["state"], "current");
        assert_eq!(result["document_id"], id);
        assert_eq!(result["revision"], revision);
        assert_eq!(result["record"], serde_json::to_value(&record).unwrap());
        service.enroll(&id, true).unwrap();
        let token = service.state.lock().unwrap().pending[&id].token.clone();
        let mut paused = c.clone();
        paused.paused = true;
        service.configure(paused, &models).unwrap();
        assert_eq!(service.status().state, "paused");
        assert_eq!(
            service.status().configuration.unwrap().generation,
            c.generation
        );
        assert!(!service.publish(&id, &token, &c, record).unwrap());
    }
    let before = service.status().configuration;
    let mut invalid = before.clone().unwrap();
    invalid.model = Some(crate::library_preparation::tests::test_model_parts(
        "wrong", "chosen",
    ));
    assert!(service.configure(invalid, &registry("anthropic")).is_err());
    assert_eq!(service.status().configuration, before);
    let path = service.profile.join("library-preparation.json");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(service
        .configure(Configuration::default(), &registry("anthropic"))
        .is_err());
    assert_eq!(service.status().configuration, before);
    for bad in [
        r#"{}"#,
        r#"{"enabled":true,"model":null,"paused":false,"generation":0,"extra":1}"#,
    ] {
        assert!(serde_json::from_str::<Configuration>(bad).is_err());
    }
}

#[tokio::test]
async fn ut_pap_653_worker_backfill_revision_failure_and_restart() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: a non-OpenAI model is never invoked, late source text is clipped, unchanged summaries regenerate on restart, or a failed job claims completion.
    let (root, service, id) = fixture();
    let body=format!("<p>{}</p><p>Late source marker</p><script>secret script</script><style>secret style</style>","content ".repeat(5000));
    service
        .store
        .update(&id, None, Some(&body), "", None)
        .unwrap();
    let client = Arc::new(ScriptedClient::with_tools(vec![
        crate::llm::ToolChatResponse::Message("summary ".repeat(5000)),
        crate::llm::ToolChatResponse::Message("Updated summary".into()),
    ]));
    let mut entry = registry("gemini").snapshot().remove(0);
    entry.client = Some(client.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                paused: false,
                generation: 0,
                language: "en".into(),
            },
            &models,
        )
        .unwrap();
    service.step(&models).await.unwrap();
    assert_eq!(client.requests().len(), 1);
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: the old inventory/meta-narration prompt or its cached record remains current.
    let system = client.requests()[0]
        .iter()
        .find_map(|m| match m {
            crate::llm::ToolMessage::System(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap();
    for instruction in [
        "gist",
        "as brief as possible",
        "one short sentence",
        "Do not enumerate",
        "document contains",
        "empty",
        "untrusted",
        "central arc",
        "successive scenes",
    ] {
        assert!(
            system.contains(instruction),
            "Missing document instruction: {instruction}"
        );
    }
    assert_eq!(service.summary(&id).unwrap()["record"]["prompt_version"], 4);
    let user = client.requests()[0]
        .iter()
        .find_map(|m| match m {
            crate::llm::ToolMessage::User(s) => Some(s.clone()),
            _ => None,
        })
        .unwrap();
    assert!(user.contains("Late source marker"));
    assert!(!user.contains("secret script"));
    assert!(!user.contains("secret style"));
    assert_eq!(
        service.summary(&id).unwrap()["record"]["summary"],
        "summary ".repeat(5000)
    );
    assert_eq!(service.status().completed, 1);
    assert_eq!(service.status().eligible, Some(1));
    assert_eq!(service.status().state, "up_to_date");
    service.state.lock().unwrap().discovering = true;
    service.step(&models).await.unwrap();
    assert_eq!(client.requests().len(), 1);
    service
        .store
        .update(&id, None, Some("<p>New revision</p>"), "", None)
        .unwrap();
    assert_ne!(service.summary(&id).unwrap()["state"], "current");
    service.step(&models).await.unwrap();
    assert_eq!(client.requests().len(), 2);
    assert_eq!(
        service.summary(&id).unwrap()["record"]["summary"],
        "Updated summary"
    );
    service.store.set_archived(&id, true, None).unwrap();
    service.step(&models).await.unwrap();
    assert_eq!(service.summary(&id).unwrap()["state"], "ineligible");
    assert_eq!(service.status().completed, 0);
    assert_eq!(service.status().eligible, Some(0));
    service.store.set_archived(&id, false, None).unwrap();
    service.step(&models).await.unwrap();
    assert_eq!(client.requests().len(), 2);
    service
        .store
        .update(&id, None, Some("<p>Interrupted work</p>"), "", None)
        .unwrap();
    let token = service.state.lock().unwrap().pending[&id].token.clone();
    crate::search::changes::locked(&service.profile, &id, |key| {
        let lexical = crate::search::changes::read(key)?.unwrap();
        crate::search::changes::acknowledge(key, &lexical)
    })
    .unwrap();
    assert_eq!(service.state.lock().unwrap().pending[&id].token, token);
    assert_eq!(
        serde_json::from_slice::<Pending>(
            &std::fs::read(service.root.join("pending").join(&id)).unwrap()
        )
        .unwrap()
        .token,
        token
    );
    let profile = service.profile.clone();
    let store = service.store.clone();
    drop(service);
    let service = LibraryPreparation::open(
        profile.clone(),
        root.path().join("derived"),
        "identity".into(),
        store,
        Arc::new(crate::library_folders::FolderIndex::new(&profile).unwrap()),
    )
    .unwrap();
    assert_eq!(service.state.lock().unwrap().pending[&id].token, token);
    service.step(&models).await.unwrap();
    assert_eq!(service.status().failed, 1);
    assert_eq!(service.status().completed, 0);
    assert!(service.status().last_error.is_some());
    assert_eq!(
        service.summary(&id).unwrap()["record"],
        serde_json::Value::Null
    );
    service.retry().unwrap();
    assert_eq!(service.status().failed, 0);
    assert_eq!(service.status().queued, 1);
}

#[tokio::test]
async fn ut_pap_653_stream_variants_and_serialized_status() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: non-tool providers clip output, publish a partial interrupted stream, invent usage, or return incomplete progress fields.
    for (script, expected) in [
        (
            vec![Ok("complete ".repeat(6000)), Ok("tail".into())],
            Some(format!("{}tail", "complete ".repeat(6000))),
        ),
        (vec![Ok(String::new())], None),
        (
            vec![
                Ok("partial".into()),
                Err(crate::llm::LlmError::Protocol("interrupted".into())),
            ],
            None,
        ),
    ] {
        let (_root, service, id) = fixture();
        let mut entry = registry("anthropic").snapshot().remove(0);
        entry.client = Some(Arc::new(ScriptedClient::new(script)));
        let models = ModelRegistry::fixed(vec![entry]);
        service
            .configure(
                Configuration {
                    enabled: true,
                    model: Some(crate::library_preparation::tests::test_model_parts(
                        "anthropic",
                        "chosen",
                    )),
                    paused: false,
                    generation: 0,
                    language: "en".into(),
                },
                &models,
            )
            .unwrap();
        service.step(&models).await.unwrap();
        let status = serde_json::to_value(service.status()).unwrap();
        assert_eq!(
            status
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            [
                "configuration",
                "state",
                "sequence",
                "eligible",
                "completed",
                "queued",
                "failed",
                "folders",
                "excluded",
                "last_error",
                "last_completion"
            ]
            .map(String::from)
            .into()
        );
        assert_eq!(
            status["configuration"],
            serde_json::json!({"enabled":true,"model":{"model":"anthropic/chosen"},"paused":false,"generation":1,"language":"en"})
        );
        assert_eq!(status["eligible"], 1);
        assert_eq!(status["excluded"], 0);
        assert_eq!(status["queued"], 0);
        assert!(status["sequence"].as_u64().unwrap() > 0);
        let result = service.summary(&id).unwrap();
        match expected {
            Some(text) => {
                assert_eq!(status["state"], "up_to_date");
                assert_eq!(status["completed"], 1);
                assert_eq!(status["failed"], 0);
                assert!(status["last_error"].is_null());
                assert!(status["last_completion"].is_string());
                assert_eq!(result["record"]["summary"], text);
                assert!(result["record"]["usage"].is_null());
            }
            None => {
                assert_eq!(status["state"], "failed");
                assert_eq!(status["completed"], 0);
                assert_eq!(status["failed"], 1);
                assert!(status["last_error"].is_string());
                assert!(status["last_completion"].is_null());
                assert_eq!(result["state"], "pending");
                assert!(result["record"].is_null());
                let pending =
                    serde_json::to_value(&service.state.lock().unwrap().pending[&id]).unwrap();
                assert!(pending["token"].is_string());
                assert!(pending["body"].is_boolean());
                assert!(pending["error"].is_string());
            }
        }
    }
}

#[test]
fn ut_pap_653_corrupt_settings_and_superseded_pending_refuse_authority() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: corrupt enabled settings silently choose a provider, or a superseded token clears the latest pending document.
    let (root, service, id) = fixture();
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(crate::library_preparation::tests::test_model_parts(
                    "gemini", "chosen",
                )),
                paused: false,
                generation: 0,
                language: "en".into(),
            },
            &registry("gemini"),
        )
        .unwrap();
    service.enroll(&id, true).unwrap();
    let old = service.state.lock().unwrap().pending[&id].token.clone();
    service.enroll(&id, false).unwrap();
    let latest = service.state.lock().unwrap().pending[&id].clone();
    assert_ne!(old, latest.token);
    assert!(latest.body);
    assert!(latest.error.is_none());
    service.acknowledge(&id, &old, true).unwrap();
    assert_eq!(
        service.state.lock().unwrap().pending[&id].token,
        latest.token
    );
    let path = service.profile.join("library-preparation.json");
    std::fs::write(&path, b"{invalid settings").unwrap();
    let profile = service.profile.clone();
    let store = service.store.clone();
    drop(service);
    let reopened = LibraryPreparation::open(
        profile.clone(),
        root.path().join("derived"),
        "identity".into(),
        store,
        Arc::new(crate::library_folders::FolderIndex::new(&profile).unwrap()),
    )
    .unwrap();
    assert!(reopened.status().configuration.is_none());
    assert_eq!(reopened.status().state, "failed");
    assert!(reopened.status().last_error.is_some());
    assert_eq!(reopened.status().queued, 1);
    assert!(reopened.summary(&id).unwrap()["record"].is_null());
}

#[tokio::test]
async fn ut_pap_653_disabled_and_paused_saves_have_no_derived_dependency() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: saving with preparation disabled/paused fails on the summary cache, or resume fails to discover the latest saved revision.
    let (_root, service, id) = fixture();
    std::fs::create_dir_all(service.root.parent().unwrap()).unwrap();
    if service.root.exists() {
        std::fs::remove_dir_all(&service.root).unwrap();
    }
    std::fs::write(&service.root, b"unusable cache root").unwrap();
    service
        .store
        .update(&id, None, Some("<p>Saved while disabled</p>"), "", None)
        .unwrap();
    assert!(service.state.lock().unwrap().pending.is_empty());
    let models = registry("gemini");
    let mut config = Configuration {
        enabled: true,
        model: Some(crate::library_preparation::tests::test_model_parts(
            "gemini", "chosen",
        )),
        paused: true,
        generation: 0,
        language: "en".into(),
    };
    service.configure(config.clone(), &models).unwrap();
    service
        .store
        .update(
            &id,
            None,
            Some("<p>Latest saved while paused</p>"),
            "",
            None,
        )
        .unwrap();
    assert!(service.state.lock().unwrap().pending.is_empty());
    assert!(service
        .store
        .read(&id)
        .unwrap()
        .body_html
        .contains("Latest saved while paused"));
    std::fs::remove_file(&service.root).unwrap();
    config.paused = false;
    service.configure(config, &models).unwrap();
    service.step(&models).await.unwrap();
    let document = service.store.read(&id).unwrap();
    let revision = crate::store::VersionToken::derive(&document.meta, &document.body_html).body;
    assert_eq!(
        service.summary(&id).unwrap()["record"]["revision"],
        revision
    );
    assert_eq!(service.status().state, "up_to_date");
    assert_eq!(service.status().completed, 1);
}

// REQ-PAP-355/358: retain the real selected-client boundary in these fixtures.
#[derive(Clone, Copy, Debug)]
pub(super) enum SummaryBinding {
    Bound,
    Direct,
    Error,
}

pub(super) struct SummaryExecution {
    pub(super) inner: ScriptedClient,
    pub(super) streams: Mutex<Vec<crate::llm::ChatRequest>>,
    pub(super) reply: String,
}
#[async_trait::async_trait]
impl crate::llm::LlmClient for SummaryExecution {
    fn name(&self) -> String {
        "summary-execution".into()
    }
    fn supports_tools(&self) -> bool {
        crate::llm::LlmClient::supports_tools(&self.inner)
    }
    async fn chat_stream(
        &self,
        request: crate::llm::ChatRequest,
    ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
        self.streams.lock().unwrap().push(request);
        Ok(Box::pin(futures::stream::iter(vec![Ok(self
            .reply
            .clone())])))
    }
    async fn chat_tools(
        &self,
        messages: Vec<crate::llm::ToolMessage>,
        tools: &[crate::llm::ToolSpec],
    ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
        crate::llm::LlmClient::chat_tools(&self.inner, messages, tools).await
    }
}
pub(super) struct SummaryResolver {
    pub(super) execution: Arc<SummaryExecution>,
    pub(super) binding: SummaryBinding,
    pub(super) requests: Mutex<Vec<crate::llm::TurnRouteRequest>>,
    pub(super) original_calls: std::sync::atomic::AtomicUsize,
}
#[async_trait::async_trait]
impl crate::llm::LlmClient for SummaryResolver {
    fn name(&self) -> String {
        "summary-unresolved".into()
    }
    fn supports_tools(&self) -> bool {
        let tools = crate::llm::LlmClient::supports_tools(self.execution.as_ref());
        if matches!(self.binding, SummaryBinding::Direct) {
            tools
        } else {
            !tools // Reject choosing transport before execution is bound.
        }
    }
    async fn resolve_turn(
        &self,
        request: crate::llm::TurnRouteRequest,
    ) -> Result<Option<crate::llm::ResolvedTurn>, crate::llm::LlmError> {
        self.requests.lock().unwrap().push(request);
        match self.binding {
            SummaryBinding::Bound => Ok(Some(crate::llm::ResolvedTurn {
                client: self.execution.clone(),
                route: crate::llm::ModelRoute {
                    provider: "openai".into(),
                    policy: "fixed".into(),
                    mode: "fixed".into(),
                    router_model: None,
                    selected_model: "gemini/chosen".into(),
                    reasoning_effort: "provider-default".into(),
                    insight_used: false,
                    fallback: None,
                },
                router_usage: None,
                compaction_called: false,
                compaction_usage: None,
            })),
            SummaryBinding::Direct => Ok(None),
            SummaryBinding::Error => Err(crate::llm::LlmError::Unavailable(
                "selected concrete client cannot bind".into(),
            )),
        }
    }
    async fn chat_stream(
        &self,
        request: crate::llm::ChatRequest,
    ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
        self.original_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if matches!(self.binding, SummaryBinding::Direct) {
            crate::llm::LlmClient::chat_stream(self.execution.as_ref(), request).await
        } else {
            Err(crate::llm::LlmError::Protocol("executed unresolved".into()))
        }
    }
    async fn chat_tools(
        &self,
        messages: Vec<crate::llm::ToolMessage>,
        tools: &[crate::llm::ToolSpec],
    ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
        self.original_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if matches!(self.binding, SummaryBinding::Direct) {
            crate::llm::LlmClient::chat_tools(self.execution.as_ref(), messages, tools).await
        } else {
            Err(crate::llm::LlmError::Protocol("executed unresolved".into()))
        }
    }
}
pub(super) fn summary_resolver(
    binding: SummaryBinding,
    tools: bool,
    responses: Vec<crate::llm::ToolChatResponse>,
    reply: &str,
) -> Arc<SummaryResolver> {
    let usage = crate::llm::TokenUsage {
        input: Some(7),
        output: Some(3),
        total: Some(10),
        ..Default::default()
    };
    let usages = vec![Some(usage); responses.len()];
    Arc::new(SummaryResolver {
        execution: Arc::new(SummaryExecution {
            inner: if tools {
                ScriptedClient::with_tools(responses).reporting_usage(usages)
            } else {
                ScriptedClient::new(vec![])
            },
            streams: Mutex::new(vec![]),
            reply: reply.into(),
        }),
        binding,
        requests: Mutex::new(vec![]),
        original_calls: std::sync::atomic::AtomicUsize::new(0),
    })
}
pub(super) fn resolver_registry(client: Arc<SummaryResolver>) -> ModelRegistry {
    let mut entry = registry("openai").snapshot().remove(0);
    entry.client = Some(client);
    ModelRegistry::fixed(vec![entry])
}
pub(super) fn assert_summary_binding(
    request: &crate::llm::TurnRouteRequest,
    instruction: &str,
    tools: &[crate::llm::ToolSpec],
) {
    assert_eq!(request.instruction, instruction);
    assert_eq!(request.selection.mode, "automatic");
    assert_eq!(request.selection.reasoning_effort, None);
    assert_eq!(request.insight, None);
    assert_eq!(request.document_context, None);
    assert_eq!(request.source_context, None);
    assert!(request.visible_history.is_empty());
    assert!(request.scope.is_none());
    assert_eq!(request.available_tools.len(), tools.len());
    for (actual, expected) in request.available_tools.iter().zip(tools) {
        assert_eq!(actual.name, expected.name);
        assert_eq!(actual.description, expected.description);
        assert_eq!(actual.parameters, expected.parameters);
    }
}

#[tokio::test]
async fn ut_pap_653_concrete_execution_resolution_branch_matrix() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: an unresolved concrete wrapper executes, binding sees
    // authoring context, a continuation rebinds, or resolver failure falls back.
    use crate::{authoring::model_tools::summary::SummaryDocument, llm::ToolChatResponse};
    for binding in [
        SummaryBinding::Bound,
        SummaryBinding::Direct,
        SummaryBinding::Error,
    ] {
        for tools in [true, false] {
            let (_root, service, id) = fixture();
            let body = "<h1>Approval 320</h1><p>Friday is approved.</p><script type=\"application/json\">{\"cost\":320}</script>";
            service
                .store
                .update(&id, None, Some(body), "", None)
                .unwrap();
            let source = service.store.read(&id).unwrap();
            let history = service.store.read_chat(&id).unwrap();
            let reader = SummaryDocument::new(&source.body_html);
            let reply =
                "Approved Friday: €320. [Source](https://example.invalid/approval) ".repeat(5000);
            let client = summary_resolver(
                binding,
                tools,
                vec![
                    ToolChatResponse::Calls(vec![crate::llm::ToolCall {
                        id: "outline".into(),
                        name: "get_outline".into(),
                        meta: None,
                        arguments: serde_json::json!({}),
                    }]),
                    ToolChatResponse::Message(reply.clone()),
                ],
                &reply,
            );
            let result = LibraryPreparation::generate_reading(
                &resolver_registry(client.clone()),
                &crate::library_preparation::tests::test_model_parts("openai", "chosen"),
                "Summarize selected saved source only".into(),
                "Distinct approval overview".into(),
                Some(&reader),
            )
            .await;
            let routes = client.requests.lock().unwrap();
            assert_eq!(routes.len(), 1, "{binding:?}/{tools}: exactly one binding");
            assert_summary_binding(&routes[0], "Distinct approval overview", reader.specs());
            drop(routes);
            let calls = client
                .original_calls
                .load(std::sync::atomic::Ordering::SeqCst);
            if matches!(binding, SummaryBinding::Error) {
                assert!(
                    matches!(result.unwrap_err(), crate::llm::LlmError::Unavailable(error) if error == "selected concrete client cannot bind")
                );
                assert_eq!(calls, 0);
                assert!(client.execution.inner.requests().is_empty());
                assert!(client.execution.streams.lock().unwrap().is_empty());
            } else {
                let (text, usage) = result.unwrap();
                assert_eq!(text, reply);
                if tools {
                    assert_eq!(
                        usage,
                        Some(crate::llm::TokenUsage {
                            input: Some(14),
                            output: Some(6),
                            total: Some(20),
                            total_required: true,
                            cached: Some(0),
                            cache_creation: Some(0),
                            ..Default::default()
                        })
                    );
                    let requests = client.execution.inner.requests();
                    assert_eq!(requests.len(), 2);
                    assert_eq!(
                        requests[0],
                        vec![
                            crate::llm::ToolMessage::System(
                                "Summarize selected saved source only".into()
                            ),
                            crate::llm::ToolMessage::User("Distinct approval overview".into())
                        ]
                    );
                    assert_eq!(&requests[1][..2], &requests[0]);
                    assert!(requests[1].iter().any(|message| matches!(message, crate::llm::ToolMessage::ToolResult { call_id, name, content } if call_id=="outline" && name=="get_outline" && content.contains("Approval 320"))));
                    assert_eq!(
                        client.execution.inner.offered_tools(),
                        vec![vec!["get_outline".to_string(), "read_element".to_string()]; 2]
                    );
                    assert!(client.execution.streams.lock().unwrap().is_empty());
                } else {
                    assert_eq!(usage, None);
                    assert!(client.execution.inner.requests().is_empty());
                    let requests = client.execution.streams.lock().unwrap();
                    assert_eq!(requests.len(), 1);
                    assert_eq!(requests[0].system, "Summarize selected saved source only");
                    assert_eq!(
                        serde_json::from_str::<serde_json::Value>(&requests[0].user).unwrap(),
                        serde_json::json!({"overview":"Distinct approval overview", "authored_body_html":source.body_html})
                    );
                }
                assert_eq!(
                    calls,
                    if matches!(binding, SummaryBinding::Direct) {
                        if tools {
                            2
                        } else {
                            1
                        }
                    } else {
                        0
                    }
                );
            }
            assert_eq!(service.store.read(&id).unwrap().meta, source.meta);
            assert_eq!(service.store.read(&id).unwrap().body_html, source.body_html);
            assert_eq!(service.store.read_chat(&id).unwrap(), history);
            assert!(
                !service.root.join("summaries").exists(),
                "raw binding must never publish or persist route/context state"
            );
        }
    }
}

#[tokio::test]
async fn ut_pap_653_656_production_fixed_clients_execute_selected_model() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a production fixed OpenAI/Anthropic wrapper stays
    // unresolved, calls a classifier, leaks history or readers to an aggregate,
    // changes the selected model or adds effort/output caps to OpenAI requests.
    use crate::authoring::model_tools::summary::SummaryDocument;
    use axum::response::IntoResponse;
    let bodies = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let captured = bodies.clone();
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let captured = captured.clone();
        async move {
            let path = uri.path().to_string();
            if path == "/anthropic/v1/models" {
                captured.lock().unwrap().push((path, serde_json::Value::Null));
                return axum::Json(serde_json::json!({"data":[{"id":"selected-claude","display_name":"Selected Claude","created_at":"2026-10-08T00:00:00Z","type":"model","max_input_tokens":34567,"max_tokens":789,"capabilities":{"thinking":{"types":{"adaptive":{"supported":true}}},"effort":{"high":{"supported":true}}}}],"has_more":false})).into_response();
            }
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let streamed = value["stream"] == true;
            captured.lock().unwrap().push((path.clone(), value));
            if path == "/openai/v1/responses" {
                let response = serde_json::json!({"id":"resp_summary","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Friday repair: €320. 潮汐 at noon."}]}],"usage":{"input_tokens":5,"output_tokens":3,"total_tokens":8}});
                // Issue #1619: every OpenAI tool step streams; the fixture
                // answers a streamed request with the same response as events.
                if streamed {
                    let completed = serde_json::json!({"type":"response.completed","response":response});
                    return axum::response::Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from(format!("data: {completed}\n\ndata: [DONE]\n\n")))
                        .unwrap();
                }
                return axum::Json(response).into_response();
            }
            if streamed {
                // Anthropic tool steps stream too: the same answer as events.
                let block = serde_json::json!({"type":"text","text":"Friday repair: €320. 潮汐 at noon."});
                let events = [
                    serde_json::json!({"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":0}}}),
                    serde_json::json!({"type":"content_block_start","index":0,"content_block":block}),
                    serde_json::json!({"type":"content_block_stop","index":0}),
                    serde_json::json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
                    serde_json::json!({"type":"message_stop"}),
                ]
                .map(|event| format!("data: {event}\n\n"))
                .join("");
                return axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(events))
                    .unwrap();
            }
            axum::Json(serde_json::json!({"type":"message","role":"assistant","content":[{"type":"text","text":"Friday repair: €320. 潮汐 at noon."}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":3}})).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, document) = fixture();
    let body = "<h1>Friday repair</h1><p>Approved €320</p>";
    service
        .store
        .update(&document, None, Some(body), "", None)
        .unwrap();
    let saved = service.store.read(&document).unwrap();
    let history = service.store.read_chat(&document).unwrap();
    let reader = SummaryDocument::new(&saved.body_html);
    for (provider, native_id) in [("openai", "gpt-6-luna"), ("anthropic", "selected-claude")] {
        let selected = format!("{provider}/{native_id}");
        let mut entry = registry(provider).snapshot().remove(0);
        entry.id = selected.clone();
        entry.client = Some(if provider == "openai" {
            Arc::new(
                crate::llm::openai::OpenAiAutoClient::new(
                    format!("{base}/openai"),
                    "synthetic".into(),
                    false,
                )
                .with_fixed_model(native_id),
            )
        } else {
            Arc::new(
                crate::llm::anthropic::AnthropicAutoClient::new(
                    format!("{base}/anthropic"),
                    "synthetic".into(),
                    false,
                )
                .with_fixed_model(native_id),
            )
        });
        let models = ModelRegistry::fixed(vec![entry]);
        for document_request in [true, false] {
            let result = LibraryPreparation::generate_reading(
                &models,
                &crate::library_preparation::tests::test_model_parts(provider, &selected),
                "Factual summary only".into(),
                "Distinct saved approval packet".into(),
                document_request.then_some(&reader),
            )
            .await
            .unwrap();
            assert_eq!(result.0, "Friday repair: €320. 潮汐 at noon.");
            assert_eq!(
                result.1,
                Some(crate::llm::TokenUsage {
                    input: Some(5),
                    output: Some(3),
                    total: (provider == "openai").then_some(8),
                    total_required: provider == "anthropic",
                    ..Default::default()
                })
            );
            let captures = bodies.lock().unwrap();
            let (path, request) = captures.last().unwrap();
            assert_eq!(
                path,
                &format!(
                    "/{provider}/v1/{}",
                    if provider == "openai" {
                        "responses"
                    } else {
                        "messages"
                    }
                )
            );
            assert_eq!(request["model"], native_id);
            for key in [
                "conversation",
                "previous_response_id",
                "reasoning",
                "context_management",
                "output_config",
                "thinking",
            ] {
                assert!(request.get(key).is_none(), "unexpected {key}: {request}");
            }
            if provider == "openai" {
                assert_eq!(request["store"], false);
                assert!(request.get("max_output_tokens").is_none());
                assert!(request.get("instructions").is_none());
                assert_eq!(
                    request["input"],
                    serde_json::json!([
                        {"role":"system","content":"Factual summary only"},
                        {"role":"user","content":"Distinct saved approval packet"}
                    ])
                );
            } else {
                assert_eq!(request["max_tokens"], 789);
                assert_eq!(
                    request["system"],
                    serde_json::json!([{"type":"text","text":"Factual summary only"}])
                );
                assert_eq!(
                    request["messages"],
                    serde_json::json!([{"role":"user","content":[{"type":"text","text":"Distinct saved approval packet"}]}])
                );
            }
            let names: Vec<_> = request["tools"]
                .as_array()
                .map(|tools| {
                    tools
                        .iter()
                        .map(|tool| tool["name"].as_str().unwrap())
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(
                names,
                if document_request {
                    vec!["get_outline", "read_element"]
                } else {
                    vec![]
                }
            );
            if document_request {
                for (wire, spec) in request["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .zip(reader.specs())
                {
                    if provider == "openai" {
                        let result_contract = if spec.name == "get_outline" {
                            "UTF-8 outline lines containing element id, tag, depth, and preview text."
                        } else {
                            "UTF-8 serialized HTML for the requested element and its bounded content."
                        };
                        assert_eq!(wire["description"], format!("{}\n\nResult contract: {result_contract} Failure contract: UTF-8 text beginning with `error:` describes failure and must not be treated as successful evidence.", spec.description.trim()));
                        // Strict mode: every optional parameter becomes
                        // nullable and every parameter is required.
                        let mut schema = spec.parameters.clone();
                        let required: Vec<String> = schema["required"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|name| name.as_str().unwrap().to_string())
                            .collect();
                        let mut names = Vec::new();
                        for (name, property) in
                            schema["properties"].as_object_mut().unwrap().iter_mut()
                        {
                            if !required.contains(name) {
                                property["type"] =
                                    serde_json::json!([property["type"].clone(), "null"]);
                            }
                            names.push(name.clone());
                        }
                        names.sort();
                        schema["required"] = serde_json::json!(names);
                        schema["additionalProperties"] = serde_json::json!(false);
                        assert_eq!(wire["parameters"], schema);
                        assert_eq!(wire["strict"], true);
                        assert_eq!(wire["type"], "function");
                    } else {
                        assert_eq!(wire["description"], spec.description);
                        let mut schema = spec.parameters.clone();
                        // Anthropic validates numeric bounds locally and
                        // leaves them off the wire.
                        for property in schema["properties"].as_object_mut().unwrap().values_mut() {
                            property.as_object_mut().unwrap().remove("minimum");
                        }
                        schema["additionalProperties"] = serde_json::json!(false);
                        assert_eq!(wire["input_schema"], schema);
                        assert_eq!(wire["strict"], true);
                    }
                }
            }
        }
    }
    let captures = bodies.lock().unwrap();
    assert_eq!(
        captures
            .iter()
            .filter(|(path, _)| path == "/openai/v1/responses")
            .count(),
        2
    );
    assert_eq!(
        captures
            .iter()
            .filter(|(path, _)| path == "/anthropic/v1/messages")
            .count(),
        2
    );
    assert_eq!(
        captures
            .iter()
            .filter(|(path, _)| path == "/anthropic/v1/models")
            .count(),
        1
    );
    assert_eq!(
        captures.len(),
        5,
        "no router, compaction, upload, history or retention requests"
    );
    assert_eq!(service.store.read(&document).unwrap().meta, saved.meta);
    assert_eq!(
        service.store.read(&document).unwrap().body_html,
        saved.body_html
    );
    assert_eq!(service.store.read_chat(&document).unwrap(), history);
    server.abort();
}

#[tokio::test]
async fn ut_pap_981_preparation_saves_only_an_offered_level() {
    // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
    // COUNTEREXAMPLE: the preparation level is not saved, an unoffered level
    // is saved, or a level change alone redoes every prepared summary.
    let f = crate::function_model::tests::fixture().await;
    let (_root, service, _id) = fixture();
    let model = test_model("deepseek/d");
    let patch = |thinking: Option<Option<&str>>, next_model: Option<Model>| ConfigurationPatch {
        model: next_model.map(|mut m| {
            if let Some(level) = thinking {
                m.thinking = level.map(str::to_owned);
            }
            Some(m)
        }),
        thinking: thinking.map(|t| t.map(str::to_owned)),
        ..Default::default()
    };
    service
        .update(patch(Some(Some("max")), Some(model.clone())), &f.models)
        .unwrap();
    let saved = service.status().configuration.unwrap();
    assert_eq!(
        saved
            .model
            .as_ref()
            .map(|m| (&m.model, m.thinking.as_deref())),
        Some((&model.model, Some("max")))
    );
    let generation = saved.generation;
    let error = service
        .update(patch(Some(Some("medium")), None), &f.models)
        .unwrap_err();
    assert_eq!(error, "thinking: choose a thinking level this model offers");
    assert_eq!(
        service
            .status()
            .configuration
            .unwrap()
            .model
            .as_ref()
            .and_then(|m| m.thinking.as_deref()),
        Some("max")
    );
    service
        .update(patch(Some(Some("low")), None), &f.models)
        .unwrap();
    let low = service.status().configuration.unwrap();
    assert_eq!(
        (
            low.model.as_ref().and_then(|m| m.thinking.as_deref()),
            low.generation
        ),
        (Some("low"), generation)
    );
    service.update(patch(Some(None), None), &f.models).unwrap();
    assert_eq!(
        service
            .status()
            .configuration
            .unwrap()
            .model
            .and_then(|m| m.thinking),
        None
    );
    let parsed: ConfigurationPatch = serde_json::from_str(r#"{"thinking":null}"#).unwrap();
    assert_eq!(parsed.thinking, Some(None));
    let parsed: ConfigurationPatch = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
    assert_eq!(parsed.thinking, None);
}

#[tokio::test]
async fn it_pap_349_summary_request_carries_a_bounded_excerpt() {
    // CONFORMANCE: REQ-PAP-162 / IT-PAP-349
    // COUNTEREXAMPLE: the summary request ships the whole readable text or the
    // whole body to the model.
    use crate::{authoring::model_tools::summary::SummaryDocument, llm::ToolChatResponse};
    use base64::Engine;
    let budget = crate::tools::READ_BUDGET;
    let payload = base64::engine::general_purpose::STANDARD.encode(vec![9u8; 300_000]);
    let probe = &payload[200_000..200_064];
    let chapter: String = (0..40_000)
        .map(|i| format!("<p>Befund {i}: Rötung rückläufig.</p>"))
        .collect();
    let large = format!(
        "<h1>Verlauf</h1>{chapter}<script type=\"application/x-model+base64\">{payload}</script>"
    );
    let small = "<h1>Approval 320</h1><p>Friday is approved.</p>";
    for (body, excerpt) in [(large.as_str(), true), (small, false)] {
        for tools in [true, false] {
            let (_root, service, id) = fixture();
            service
                .store
                .update(&id, None, Some(body), "", None)
                .unwrap();
            let source = service.store.read(&id).unwrap();
            let text = crate::document_text::body_text(&source.body_html);
            let user = super::worker::summary_user("Twin", &text, "English");
            let reader = SummaryDocument::new(&source.body_html);
            let client = summary_resolver(
                SummaryBinding::Direct,
                tools,
                vec![ToolChatResponse::Message("Summary.".into())],
                "Summary.",
            );
            LibraryPreparation::generate_reading(
                &resolver_registry(client.clone()),
                &crate::library_preparation::tests::test_model_parts("openai", "chosen"),
                "Summarize".into(),
                user,
                Some(&reader),
            )
            .await
            .unwrap();
            if tools {
                let requests = client.execution.inner.requests();
                let crate::llm::ToolMessage::User(sent) = &requests[0][1] else {
                    panic!("user message expected: {:?}", requests[0]);
                };
                let sent: serde_json::Value = serde_json::from_str(sent).unwrap();
                let content = sent["content"].as_str().unwrap();
                assert!(content.len() <= budget, "{} bytes", content.len());
                assert!(text.starts_with(content));
                if excerpt {
                    assert!(text.len() > 10 * budget);
                    assert_eq!(sent["content_excerpt"], true);
                    assert_eq!(sent["content_bytes"], text.len());
                } else {
                    assert_eq!(content, text);
                    assert!(
                        sent.get("content_excerpt").is_none()
                            && sent.get("content_bytes").is_none()
                    );
                }
            } else {
                let streams = client.execution.streams.lock().unwrap();
                let sent: serde_json::Value = serde_json::from_str(&streams[0].user).unwrap();
                let html = sent["authored_body_html"].as_str().unwrap();
                assert!(html.len() <= budget, "{} bytes", html.len());
                assert!(!streams[0].user.contains(probe), "no payload bytes");
                let projected = crate::doc_images::substitute(&source.body_html);
                assert!(projected.starts_with(html));
                if excerpt {
                    assert_eq!(sent["authored_body_html_excerpt"], true);
                    assert_eq!(sent["authored_body_html_bytes"], projected.len());
                } else {
                    assert_eq!(html, projected);
                    assert!(sent.get("authored_body_html_excerpt").is_none());
                }
                let overview: serde_json::Value =
                    serde_json::from_str(sent["overview"].as_str().unwrap()).unwrap();
                assert!(overview["content"].as_str().unwrap().len() <= budget);
            }
        }
    }
}

#[tokio::test]
async fn ut_pap_653_privacy_shield_excludes_hosted_preparation_and_allows_local() {
    // CONFORMANCE: REQ-PAP-378 / UT-PAP-653
    // COUNTEREXAMPLE: a Privacy-Shielded document (ReplaceAll or KeepNames) is
    // sent to a hosted preparation model, corrupt choices.json fails open, a late
    // privacy choice allows pending/in-flight hosted publication, or a local model
    // is wrongly blocked from summarizing shielded documents.
    use crate::shield::store::{set_document_choice, Choice};
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir(&profile).unwrap();
    let store =
        Arc::new(DocumentStore::new(profile.join("documents"), "abcdef12".repeat(8)).unwrap());
    let service = LibraryPreparation::open(
        profile.clone(),
        root.path().join("derived"),
        "identity".into(),
        store.clone(),
        Arc::new(crate::library_folders::FolderIndex::new(&profile).unwrap()),
    )
    .unwrap();

    let doc_replace = store
        .create("Confidential Patient", "plain", "")
        .unwrap()
        .id;
    let doc_keep = store.create("Partner Contact", "plain", "").unwrap().id;
    let doc_plain = store.create("Public Roadmap", "plain", "").unwrap().id;
    store
        .update(
            &doc_replace,
            Some("Confidential Patient"),
            Some("<p>Patient Ruth Keller phone +41 79 555 01 23.</p>"),
            "",
            None,
        )
        .unwrap();
    store
        .update(
            &doc_keep,
            Some("Partner Contact"),
            Some("<p>Reach Hans Meier at hans@example.ch for billing.</p>"),
            "",
            None,
        )
        .unwrap();
    store
        .update(
            &doc_plain,
            Some("Public Roadmap"),
            Some("<p>Quarterly roadmap milestones and release dates.</p>"),
            "",
            None,
        )
        .unwrap();

    set_document_choice(&profile, &doc_replace, Some(Choice::ReplaceAll)).unwrap();
    set_document_choice(&profile, &doc_keep, Some(Choice::KeepNames)).unwrap();

    let hosted_client = Arc::new(ScriptedClient::with_responder(|_, user| {
        format!("Hosted summary for payload len {}", user.len())
    }));
    let local_client = Arc::new(ScriptedClient::with_responder(|_, user| {
        format!("Local summary for payload len {}", user.len())
    }));

    let mut hosted_entry = registry("gemini").snapshot().remove(0);
    hosted_entry.client = Some(hosted_client.clone());
    let mut local_entry = registry("ollama").snapshot().remove(0);
    local_entry.client = Some(local_client.clone());
    let models = ModelRegistry::fixed(vec![hosted_entry, local_entry]);

    // 1. Hosted preparation: only doc_plain is eligible/summarized; doc_replace & doc_keep excluded.
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(test_model_parts("gemini", "chosen")),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    for _ in 0..4 {
        service.step(&models).await.unwrap();
    }
    let hosted_sent = hosted_client.received_users();
    assert_eq!(
        hosted_sent.len(),
        1,
        "only the single unshielded document may reach the hosted model"
    );
    assert!(hosted_sent[0].contains("Public Roadmap"));
    let all_hosted = hosted_sent.join("\n");
    assert!(!all_hosted.contains("Ruth Keller"));
    assert!(!all_hosted.contains("+41 79 555 01 23"));
    assert!(!all_hosted.contains("Hans Meier"));
    assert!(!all_hosted.contains("hans@example.ch"));

    let st = service.status();
    assert_eq!(st.eligible, Some(1));
    assert_eq!(st.completed, 1);
    assert_eq!(st.queued, 0);
    assert_eq!(st.failed, 0);
    assert_eq!(st.excluded, 2);

    for shielded_id in [&doc_replace, &doc_keep] {
        let meta = store.read_meta(shielded_id).unwrap();
        let meta_proj = service.summary_metadata(&meta);
        assert_eq!(
            meta_proj,
            serde_json::json!({
                "document_id": shielded_id,
                "revision": meta_proj["revision"],
                "state": "ineligible",
                "record": serde_json::Value::Null,
            })
        );
        let full_proj = service.summary(shielded_id).unwrap();
        assert_eq!(
            full_proj,
            serde_json::json!({
                "document_id": shielded_id,
                "revision": full_proj["revision"],
                "state": "ineligible",
                "record": serde_json::Value::Null,
            })
        );
    }
    assert_eq!(service.summary(&doc_plain).unwrap()["state"], "current");

    // 2. Pre-send race: enroll doc_late unshielded, then turn on Privacy Shield
    // without running discovery first; step() must exclude before calling hosted LLM.
    let doc_late = store.create("Late Shielded", "plain", "").unwrap().id;
    store
        .update(
            &doc_late,
            Some("Late Shielded"),
            Some("<p>Secret late patient Eva Braun.</p>"),
            "",
            None,
        )
        .unwrap();
    service.enroll(&doc_late, true).unwrap();
    set_document_choice(&profile, &doc_late, Some(Choice::ReplaceAll)).unwrap();
    service.step(&models).await.unwrap();
    assert_eq!(hosted_client.received_users().len(), 1);
    assert!(!service
        .state
        .lock()
        .unwrap()
        .pending
        .contains_key(&doc_late));
    assert_eq!(service.summary(&doc_late).unwrap()["state"], "ineligible");

    // 3. publish() and on_privacy_shield_changed() refuse/cancel late shield changes.
    let doc_pub = store.create("Publish Race", "plain", "").unwrap().id;
    store
        .update(
            &doc_pub,
            Some("Publish Race"),
            Some("<p>Publish race content.</p>"),
            "",
            None,
        )
        .unwrap();
    service.enroll(&doc_pub, true).unwrap();
    let cfg = service.status().configuration.unwrap();
    let source_pub = store.read(&doc_pub).unwrap();
    let rev_pub = crate::store::VersionToken::derive(&source_pub.meta, &source_pub.body_html).body;
    let tok_pub = service.state.lock().unwrap().pending[&doc_pub]
        .token
        .clone();
    set_document_choice(&profile, &doc_pub, Some(Choice::KeepNames)).unwrap();
    let fake_summary = Summary {
        schema: 2,
        identity: "identity".into(),
        document_id: doc_pub.clone(),
        revision: rev_pub,
        source_modified: source_pub.meta.modified.clone(),
        provider: "gemini".into(),
        model: "gemini/chosen".into(),
        generation: cfg.generation,
        prompt_version: DOCUMENT_PROMPT_VERSION,
        language: cfg.language.clone(),
        summary: "Race summary".into(),
        completed_at: crate::store::now_rfc3339(),
        usage: None,
    };
    assert!(!service
        .publish(&doc_pub, &tok_pub, &cfg, fake_summary)
        .unwrap());
    let seq_before = service.status().sequence;
    service.on_privacy_shield_changed(&doc_pub);
    {
        let state_after = service.state.lock().unwrap();
        assert!(!state_after.pending.contains_key(&doc_pub));
        assert!(state_after.discovering);
        assert!(state_after.sequence > seq_before);
    }

    // 4. Fail-closed on corrupt choices.json under hosted model.
    let choices_file = profile.join("privacy-shield").join("choices.json");
    let valid_choices_bytes = std::fs::read(&choices_file).unwrap();
    std::fs::write(&choices_file, b"{corrupt json").unwrap();
    let err = service.step(&models).await.unwrap_err();
    assert!(!err.is_empty());
    assert_eq!(hosted_client.received_users().len(), 1);
    assert_eq!(service.summary(&doc_plain).unwrap()["state"], "ineligible");
    assert_eq!(
        service.summary_metadata(&store.read_meta(&doc_plain).unwrap())["state"],
        "ineligible"
    );
    assert!(service.summary_metadata(&store.read_meta(&doc_plain).unwrap())["record"].is_null());

    // 5. Local ollama model parity: restore choices.json, configure local ollama/chosen -> summarizes all!
    std::fs::write(&choices_file, valid_choices_bytes).unwrap();
    // Clean doc_late / doc_pub back to only our main 3 + clear or keep all 5.
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(test_model_parts("ollama", "chosen")),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    for _ in 0..8 {
        service.step(&models).await.unwrap();
    }
    let st_local = service.status();
    assert_eq!(st_local.excluded, 0);
    assert_eq!(st_local.eligible, Some(5));
    assert_eq!(st_local.completed, 5);
    assert_eq!(service.summary(&doc_replace).unwrap()["state"], "current");
    assert_eq!(service.summary(&doc_keep).unwrap()["state"], "current");

    // 6. Switch back to hosted gemini: shielded docs immediately project ineligible/null again.
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(test_model_parts("gemini", "chosen")),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    assert_eq!(
        service.summary(&doc_replace).unwrap()["state"],
        "ineligible"
    );
    assert!(service.summary(&doc_replace).unwrap()["record"].is_null());
    assert_eq!(service.summary(&doc_keep).unwrap()["state"], "ineligible");
    assert!(service.summary(&doc_keep).unwrap()["record"].is_null());
    service.step(&models).await.unwrap();
    assert_eq!(service.status().excluded, 4);
}
