//! Unit tests for DET-PAP-433..436 (issues #1787, #1866):
//! UT-PAP-1094, UT-PAP-1095, UT-PAP-1096, UT-PAP-1097, and provider table parity.
use super::*;
use crate::config::{LlmConfig, NativeLlmConfig, NativeQuantization, ToolLoopConfig};
use crate::llm::{
    ChatRequest, LlmClient, ModelRoute, ResolvedTurn, RoutedModelCapability,
    RoutedProviderCapabilities, TokenStream, ToolChatResponse, ToolChatStep, ToolMessage, ToolSpec,
    TurnRouteRequest, TurnSelection,
};
use crate::model_registry::{ModelEntry, ModelRegistry};
use crate::ui_preferences::UiPreferenceStore;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RecordingClient {
    provider: String,
    level: Option<String>,
    routed: Option<RoutedProviderCapabilities>,
    requests: Arc<Mutex<Vec<Option<String>>>>,
    route_requests: Arc<Mutex<Vec<TurnSelection>>>,
}

#[async_trait::async_trait]
impl LlmClient for RecordingClient {
    fn name(&self) -> String {
        format!("{}:{:?}", self.provider, self.level)
    }

    async fn chat_stream(
        &self,
        _request: ChatRequest,
    ) -> Result<TokenStream, crate::llm::LlmError> {
        Err(crate::llm::LlmError::Protocol("unused in unit test".into()))
    }

    async fn chat_tools(
        &self,
        _messages: Vec<ToolMessage>,
        _tools: &[ToolSpec],
    ) -> Result<ToolChatStep, crate::llm::LlmError> {
        self.requests.lock().unwrap().push(self.level.clone());
        Ok(ToolChatStep {
            response: ToolChatResponse::Message("ok".into()),
            usage: None,
            call_id: "call-1".into(),
            telemetry: vec![],
            local: false,
        })
    }

    fn with_thinking_override(&self, level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
        if self.provider == "ollama" {
            return None;
        }
        Some(Arc::new(RecordingClient {
            provider: self.provider.clone(),
            level: level.map(str::to_owned),
            routed: self.routed.clone(),
            requests: self.requests.clone(),
            route_requests: self.route_requests.clone(),
        }))
    }

    async fn routed_capabilities(
        &self,
    ) -> Result<Option<RoutedProviderCapabilities>, crate::llm::LlmError> {
        Ok(self.routed.clone())
    }

    async fn resolve_turn(
        &self,
        request: TurnRouteRequest,
    ) -> Result<Option<ResolvedTurn>, crate::llm::LlmError> {
        let Some(_) = &self.routed else {
            return Ok(None);
        };
        self.route_requests
            .lock()
            .unwrap()
            .push(request.selection.clone());
        let bound = Arc::new(RecordingClient {
            provider: format!("{}-bound", self.provider),
            level: request.selection.reasoning_effort.clone(),
            routed: None,
            requests: self.requests.clone(),
            route_requests: self.route_requests.clone(),
        });
        Ok(Some(ResolvedTurn {
            client: bound,
            route: ModelRoute {
                provider: self.provider.clone(),
                policy: "test".into(),
                mode: request.selection.mode.clone(),
                router_model: None,
                selected_model: format!("resolved-{}", request.selection.mode),
                reasoning_effort: request
                    .selection
                    .reasoning_effort
                    .unwrap_or_else(|| "default".into()),
                insight_used: false,
                fallback: None,
            },
            router_usage: None,
            compaction_called: false,
            compaction_usage: None,
        }))
    }
}

fn tool_loop() -> ToolLoopConfig {
    ToolLoopConfig {
        max_iterations: 0,
        max_identical_calls: 0,
        max_stale_reads: 0,
        max_no_progress_writes: 0,
        max_request_chars: 0,
    }
}

fn config_row(provider: &str, model: &str) -> LlmConfig {
    LlmConfig {
        provider: provider.into(),
        model: model.into(),
        url: "http://127.0.0.1:9".into(),
        inference_geo: None,
        api_key_env: None,
        api_key: None,
        web_search: false,
        thinking_level: None,
        chaining: false,
        context_window: None,
        file_upload: None,
        native: None,
        tool_loop: tool_loop(),
    }
}

fn entry_for(
    provider: &str,
    id: &str,
    model: &str,
    client: Option<Arc<dyn LlmClient>>,
    unavailable_reason: Option<&str>,
) -> (ModelEntry, LlmConfig) {
    (
        ModelEntry {
            id: id.into(),
            label: id.into(),
            client,
            unavailable_reason: unavailable_reason.map(str::to_owned),
            tool_loop: tool_loop(),
            file_upload: None,
            provider: provider.into(),
            web_search: false,
            blurb: None,
        },
        config_row(provider, model),
    )
}

#[test]
fn ut_pap_1094_model_references_and_migration() {
    // CONFORMANCE: REQ-PAP-427 / UT-PAP-1094
    // COUNTEREXAMPLE: a migration that numbers after platform filtering maps
    // `m1` to the cloud row on Windows; a rewrite of `m7` to the last row is
    // rejected; a partial write on error mutates files or writes a receipt.

    // (1) parse / Display round-trip & malformed refusals.
    for raw in [
        "gemini/auto",
        "openai/gpt-5.6-terra",
        "mistralrs/mistralrs-community/gemma-4-31B-it-UQFF",
        "unknown-provider/some-future-model",
    ] {
        let parsed = ModelRef::parse(raw).unwrap();
        assert_eq!(parsed.to_string(), raw);
        let round: ModelRef =
            serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
        assert_eq!(round, parsed);
    }
    assert_eq!(ModelRef::parse("gemini/auto").unwrap().target, Target::Auto);
    assert_eq!(
        ModelRef::parse("mistralrs/mistralrs-community/gemma-4-31B-it-UQFF")
            .unwrap()
            .model_name(),
        Some("mistralrs-community/gemma-4-31B-it-UQFF")
    );
    for bad in ["", "m0", "gemini/", "/x", "OpenAI/gpt"] {
        let err = ModelRef::parse(bad).unwrap_err();
        assert_eq!(err, format!("malformed model reference {bad}"));
    }

    // (2) Registry / config references in order + duplicate disambiguation.
    let configs = [
        config_row("openai", "gpt-5.6-terra"),
        config_row("gemini", "gemini-auto-router"),
        config_row("anthropic", "anthropic-catalogue"),
        config_row("xai", "grok-5"),
        config_row("p", "m"),
        config_row("p", "m"),
        config_row("p", "m"),
    ];
    let config_refs: Vec<&LlmConfig> = configs.iter().collect();
    let computed: Vec<String> = references_for(&config_refs)
        .into_iter()
        .map(|r| r.to_string())
        .collect();
    assert_eq!(
        computed,
        vec![
            "openai/gpt-5.6-terra",
            "gemini/auto",
            "anthropic/catalogue",
            "xai/grok-5",
            "p/m",
            "p/m~2",
            "p/m~3",
        ]
    );

    // (3) & (4) & (5) Sentinel stores across all listed files; pre-platform-filtering rows.
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let fp = "identity-1";
    let profile_dir = crate::identities::profiles_directory(data).join(fp);
    std::fs::create_dir_all(profile_dir.join("library-workspaces")).unwrap();

    // Note: row 1 (m1) is a local row that would be filtered on Windows; keeping
    // rows before platform filtering preserves m1 -> mistralrs/... and m2 -> openai/auto.
    let rows = vec![
        ("xai".into(), "grok-5".into()),
        (
            "mistralrs".into(),
            "mistralrs-community/gemma-4-31B-it-UQFF".into(),
        ),
        ("openai".into(), "openai-auto-router".into()),
    ];

    let workspace_envelope = json!({
        "profiles": {
            "doc-1": { "modelId": "m0", "routeMode": "sol", "thinkingEffort": "high" },
            "doc-2": { "modelId": "m2", "routeMode": "sol", "thinkingEffort": "low" },
            "doc-3": { "modelId": "m7", "routeMode": "automatic", "thinkingEffort": null },
            "doc-4": { "modelId": "gemini/gemini-4-argon", "routeMode": "automatic", "thinkingEffort": "medium" }
        },
        "newDocumentDefault": { "modelId": "m1", "routeMode": "automatic", "thinkingEffort": null }
    });
    let ui_prefs = json!({
        "papyrus-model": "m0",
        "papyrus-openai-mode": "sol",
        "papyrus-anthropic-mode": "sonnet",
        "papyrus-gemini-mode": "flash",
        "papyrus-openai-reasoning-effort": "high",
        "papyrus-anthropic-reasoning-effort": "low",
        "papyrus-gemini-reasoning-effort": "low",
        "papyrus-thinking-level:deepseek": "max",
        "papyrus-ollama-cloud-models": serde_json::to_string(&json!(["m0", "m7", "ollama-cloud/qwen3"])).unwrap(),
        "ambient.feedback_model": serde_json::to_string(&json!({ "provider": "xai", "id": "m0", "thinking": "high" })).unwrap(),
        "ambient.revision_model": serde_json::to_string(&json!({ "provider": "openai", "id": "m7" })).unwrap(),
        format!("papyrus-workspace:{fp}"): serde_json::to_string(&workspace_envelope).unwrap(),
    });
    let prefs_path = data.join("ui-preferences.json");
    let local_path = data.join(".local-model-selection.json");
    let prep_path = profile_dir.join("library-preparation.json");
    let lib_ws_path = profile_dir
        .join("library-workspaces")
        .join("workspace.json");

    std::fs::write(&prefs_path, serde_json::to_vec(&ui_prefs).unwrap()).unwrap();
    std::fs::write(
        &local_path,
        serde_json::to_vec(&json!(["m1", "m7", "ollama/qwen"])).unwrap(),
    )
    .unwrap();
    std::fs::write(
        &prep_path,
        serde_json::to_vec(&json!({
            "model": { "provider": "xai", "id": "m0" },
            "thinking": "high"
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        &lib_ws_path,
        serde_json::to_vec(&json!({
            "view": {
                "model_selection": { "modelId": "m2", "routeMode": "sol", "thinkingEffort": "low" }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // (6) Inject failure while writing the third file (.local-model-selection / library-preparation).
    let before_prefs = std::fs::read(&prefs_path).unwrap();
    let before_local = std::fs::read(&local_path).unwrap();
    let before_prep = std::fs::read(&prep_path).unwrap();
    let before_lib_ws = std::fs::read(&lib_ws_path).unwrap();

    migrate::FAIL_WRITE.with(|cell| {
        *cell.borrow_mut() = Some(".library-preparation.json.model-references.tmp".into());
    });
    let fail = migrate::run(data, &rows).unwrap_err();
    migrate::FAIL_WRITE.with(|cell| *cell.borrow_mut() = None);
    assert!(fail.contains("injected failure"));
    assert_eq!(std::fs::read(&prefs_path).unwrap(), before_prefs);
    assert_eq!(std::fs::read(&local_path).unwrap(), before_local);
    assert_eq!(std::fs::read(&prep_path).unwrap(), before_prep);
    assert_eq!(std::fs::read(&lib_ws_path).unwrap(), before_lib_ws);
    assert!(!data.join(migrate::RECEIPT).exists());

    // Real migration run succeeds and writes receipt.
    let outcome = migrate::run(data, &rows).unwrap();
    assert!(matches!(outcome, migrate::Outcome::Migrated(ref paths) if !paths.is_empty()));
    assert!(data.join(migrate::RECEIPT).exists());

    // Assert every single field individually.
    let after_prefs: Value = serde_json::from_slice(&std::fs::read(&prefs_path).unwrap()).unwrap();
    let after_obj = after_prefs.as_object().unwrap();
    for retired in [
        "papyrus-model",
        "papyrus-openai-mode",
        "papyrus-anthropic-mode",
        "papyrus-gemini-mode",
        "papyrus-openai-reasoning-effort",
        "papyrus-anthropic-reasoning-effort",
        "papyrus-gemini-reasoning-effort",
        "papyrus-thinking-level:deepseek",
        "ambient.feedback_model",
        "ambient.revision_model",
    ] {
        assert!(
            !after_obj.contains_key(retired),
            "retired key {retired} survived"
        );
    }
    let cloud_models: Value =
        serde_json::from_str(after_obj["papyrus-ollama-cloud-models"].as_str().unwrap()).unwrap();
    assert_eq!(
        cloud_models,
        json!(["xai/grok-5", "retired/m7", "ollama-cloud/qwen3"])
    );
    let env: Value = serde_json::from_str(
        after_obj[&format!("papyrus-workspace:{fp}")]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    // Stale `routeMode` on concrete doc-1 is stripped because xai/grok-5 is not auto.
    assert_eq!(
        env["profiles"]["doc-1"],
        json!({ "model": "xai/grok-5", "thinking": "high" })
    );
    assert_eq!(
        env["profiles"]["doc-2"],
        json!({ "model": "openai/auto", "route": "sol", "thinking": "low" })
    );
    assert_eq!(env["profiles"]["doc-3"], json!({ "model": "retired/m7" }));
    assert_eq!(
        env["profiles"]["doc-4"],
        json!({ "model": "gemini/gemini-4-argon", "thinking": "medium" })
    );
    // Counterexample step 5: m1 mapped to mistralrs/..., not to openai/auto!
    assert_eq!(
        env["newDocumentDefault"],
        json!({ "model": "mistralrs/mistralrs-community/gemma-4-31B-it-UQFF" })
    );

    let after_local: Value = serde_json::from_slice(&std::fs::read(&local_path).unwrap()).unwrap();
    assert_eq!(
        after_local,
        json!([
            "mistralrs/mistralrs-community/gemma-4-31B-it-UQFF",
            "retired/m7",
            "ollama/qwen"
        ])
    );

    let after_prep: Value = serde_json::from_slice(&std::fs::read(&prep_path).unwrap()).unwrap();
    assert_eq!(
        after_prep,
        json!({ "model": { "model": "xai/grok-5", "thinking": "high" } })
    );

    let after_lib_ws: Value =
        serde_json::from_slice(&std::fs::read(&lib_ws_path).unwrap()).unwrap();
    assert_eq!(
        after_lib_ws["view"]["model_selection"],
        json!({ "model": "openai/auto", "route": "sol", "thinking": "low" })
    );

    let after_ambient: Value =
        serde_json::from_slice(&std::fs::read(profile_dir.join("ambient-settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        after_ambient["model"],
        json!({ "model": "xai/grok-5", "thinking": "high" })
    );
    assert_eq!(
        after_ambient["revision_model"],
        json!({ "model": "retired/m7" })
    );

    // Style workspace translate on read: positional id -> ref/retired, "auto" untouched.
    assert_eq!(migrate::translate("m2").as_deref(), Some("openai/auto"));
    assert_eq!(migrate::translate("m7").as_deref(), Some("retired/m7"));
    assert_eq!(migrate::translate("auto"), None);

    // (7) Second run with receipt present is a no-op.
    assert_eq!(
        migrate::run(data, &rows).unwrap(),
        migrate::Outcome::AlreadyDone
    );
}

#[test]
fn ut_pap_1095_model_choice_conversions_and_validation() {
    // CONFORMANCE: REQ-PAP-427 / UT-PAP-1095
    // COUNTEREXAMPLE: dropping thinkingEffort, accepting route on a concrete model,
    // unknown fields on ModelChoice, or rewriting concrete openai/gpt-5.6-sol to openai/auto.

    // Writing profile: sentinel, zero, null.
    let wp = ModelChoice::from_writing_profile(Some("openai/auto"), Some("sol"), Some("high"))
        .unwrap()
        .unwrap();
    assert_eq!(wp.model.to_string(), "openai/auto");
    assert_eq!(wp.route.as_deref(), Some("sol"));
    assert_eq!(wp.thinking.as_deref(), Some("high"));

    let zero_wp = ModelChoice::from_writing_profile(Some("xai/grok-5"), Some("automatic"), None)
        .unwrap()
        .unwrap();
    assert_eq!(zero_wp.model.to_string(), "xai/grok-5");
    assert_eq!(zero_wp.route, None);
    assert_eq!(zero_wp.thinking, None);

    assert_eq!(
        ModelChoice::from_writing_profile(None, None, None).unwrap(),
        None
    );

    // Function model / Library preparation.
    let fm = ModelChoice::from_function_model(Some("deepseek"), Some("deepseek/d"), Some("high"))
        .unwrap()
        .unwrap();
    assert_eq!(fm.model.to_string(), "deepseek/d");
    assert_eq!(fm.route, None);
    assert_eq!(fm.thinking.as_deref(), Some("high"));

    let zero_fm = ModelChoice::from_function_model(Some("xai"), Some("grok-5"), None)
        .unwrap()
        .unwrap();
    assert_eq!(zero_fm.model.to_string(), "xai/grok-5");
    assert_eq!(zero_fm.thinking, None);
    assert_eq!(
        ModelChoice::from_function_model(Some("xai"), None, None).unwrap(),
        None
    );

    // Style workspace selection.
    let sw = ModelChoice::from_style_workspace(
        Some("openai/auto"),
        Some("sol"),
        Some("medium"),
        Some("high"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(sw.model.to_string(), "openai/auto");
    assert_eq!(sw.route.as_deref(), Some("sol"));
    assert_eq!(sw.thinking.as_deref(), Some("high"));
    assert_eq!(
        ModelChoice::from_style_workspace(None, Some("automatic"), None, None).unwrap(),
        None
    );

    // Round-trip + no rewrite of concrete openai/gpt-5.6-sol.
    let concrete: ModelChoice =
        serde_json::from_str(r#"{"model":"openai/gpt-5.6-sol","thinking":"high"}"#).unwrap();
    assert_eq!(concrete.model.to_string(), "openai/gpt-5.6-sol");
    assert_eq!(concrete.route, None);
    assert_eq!(concrete.thinking.as_deref(), Some("high"));
    assert_eq!(
        serde_json::to_value(&concrete).unwrap(),
        json!({ "model": "openai/gpt-5.6-sol", "thinking": "high" })
    );

    // Refuses unknown fields and route on concrete model.
    assert!(serde_json::from_str::<ModelChoice>(r#"{"model":"xai/grok","unknown":1}"#).is_err());
    let err =
        serde_json::from_str::<ModelChoice>(r#"{"model":"openai/gpt-5.6-sol","route":"sol"}"#)
            .unwrap_err()
            .to_string();
    assert!(err.contains("route is only for an automatic choice"));
}

#[tokio::test]
async fn ut_pap_1096_and_ut_pap_1097_listing_and_resolver() {
    // CONFORMANCE: REQ-PAP-428, REQ-PAP-429 / UT-PAP-1096
    // CONFORMANCE: REQ-PAP-428 / UT-PAP-1097
    // COUNTEREXAMPLE: offering gemini/auto to library_preparation, leaving deepseek/x
    // thinking null, or substituting the first available client when the chosen ref fails.
    assert_eq!(Function::parse("writing").unwrap(), Function::Writing);
    assert_eq!(
        Function::parse("library_preparation").unwrap(),
        Function::LibraryPreparation
    );
    assert_eq!(
        Function::parse("ambient_feedback").unwrap(),
        Function::AmbientFeedback
    );
    assert_eq!(
        Function::parse("ambient_revision").unwrap(),
        Function::AmbientRevision
    );
    assert_eq!(Function::parse("other").unwrap_err(), "unknown function");

    let requests = Arc::new(Mutex::new(Vec::new()));
    let route_requests = Arc::new(Mutex::new(Vec::new()));
    let make_client =
        |provider: &str, routed: Option<RoutedProviderCapabilities>| -> Arc<dyn LlmClient> {
            Arc::new(RecordingClient {
                provider: provider.into(),
                level: None,
                routed,
                requests: requests.clone(),
                route_requests: route_requests.clone(),
            })
        };

    let openai_router = make_client(
        "openai",
        Some(RoutedProviderCapabilities {
            automatic: true,
            models: vec![RoutedModelCapability {
                mode: "sol".into(),
                model: "gpt-5.6-sol".into(),
                efforts: vec!["low".into(), "high".into()],
            }],
        }),
    );
    let gemini_router = make_client(
        "gemini",
        Some(RoutedProviderCapabilities {
            automatic: true,
            models: vec![RoutedModelCapability {
                mode: "argon".into(),
                model: "gemini-4-argon".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
            }],
        }),
    );

    let (mut local_download_entry, mut local_download_cfg) = entry_for(
        "mistralrs",
        "mistralrs/mistralrs-community/gemma-4-31B-it-UQFF",
        "mistralrs-community/gemma-4-31B-it-UQFF",
        Some(make_client("mistralrs", None)),
        None,
    );
    local_download_entry.label = "Gemma 4 31B".into();
    local_download_cfg.native = Some(NativeLlmConfig {
        revision: Some("nonexistent-ut-pap-1096-rev".into()),
        uqff: Some("nonexistent.uqff".into()),
        quantization: NativeQuantization::None,
        force_cpu: false,
        max_tokens: 4096,
    });

    let rows = vec![
        entry_for(
            "openai",
            "openai/auto",
            "openai-auto-router",
            Some(openai_router),
            None,
        ),
        entry_for(
            "openai",
            "openai/gpt-5.6-sol",
            "gpt-5.6-sol",
            Some(make_client("openai", None)),
            None,
        ),
        entry_for(
            "gemini",
            "gemini/auto",
            "gemini-auto-router",
            Some(gemini_router),
            None,
        ),
        entry_for(
            "deepseek",
            "deepseek/x",
            "x",
            Some(make_client("deepseek", None)),
            None,
        ),
        entry_for(
            "ollama",
            "ollama/ready-model",
            "ready-model",
            Some(make_client("ollama", None)),
            None,
        ),
        entry_for(
            "ollama",
            "ollama/unavailable-model",
            "unavailable-model",
            None,
            Some("Ollama daemon unreachable"),
        ),
        (local_download_entry, local_download_cfg),
        entry_for(
            "xai",
            "xai/grok-5",
            "grok-5",
            Some(make_client("xai", None)),
            None,
        ),
        entry_for(
            "moonshot",
            "moonshot/kimi",
            "kimi",
            None,
            Some("MOONSHOT_API_KEY missing"),
        ),
        entry_for(
            "anthropic",
            "anthropic/hidden-model",
            "hidden-model",
            Some(make_client("anthropic", None)),
            None,
        ),
        entry_for(
            "prism",
            "prism/switched-off",
            "switched-off.gguf",
            Some(make_client("prism", None)),
            None,
        ),
    ];

    let (entries, configs): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(
        ModelRegistry::configured(entries, configs)
            .with_local_preferences(dir.path().join(".local-model-selection.json"))
            .unwrap()
            .with_hub_cache(dir.path().join("empty-hub")),
    );
    // Point mistralrs cache to empty tempdir so `local-download` is not on disk -> RowStatus::Download.
    registry.load_catalogue_for_tests("deepseek", &["x"]);
    registry.load_catalogue_for_tests("xai", &["grok-5"]);
    registry.load_catalogue_for_tests("openai", &[]);
    registry
        .set_local_enabled("mistralrs/mistralrs-community/gemma-4-31B-it-UQFF", true)
        .unwrap();
    registry
        .set_local_enabled("prism/switched-off", false)
        .unwrap();
    registry.refresh_routed().await;

    let prefs = UiPreferenceStore::open(dir.path());
    prefs
        .set(
            "papyrus-hidden-model-providers",
            Some(r#"["anthropic"]"#.into()),
        )
        .unwrap();

    // UT-PAP-1096 (1): Writing lists openai/auto & gemini/auto, omits offered:false concrete openai/gpt-5.6-sol,
    // omits hidden anthropic and switched-off prism.
    let writing = listing(&registry, &prefs, Function::Writing);
    let writing_refs: Vec<&str> = writing
        .providers
        .iter()
        .flat_map(|g| g.models.iter().map(|m| m.reference.as_str()))
        .collect();
    assert!(writing_refs.contains(&"openai/auto"));
    assert!(writing_refs.contains(&"gemini/auto"));
    assert!(!writing_refs.contains(&"openai/gpt-5.6-sol"));
    assert!(!writing_refs.contains(&"anthropic/hidden-model"));
    assert!(!writing_refs.contains(&"prism/switched-off"));

    // (2) Background functions omit automatic rows and include concrete openai/gpt-5.6-sol.
    for bg in [
        Function::LibraryPreparation,
        Function::AmbientFeedback,
        Function::AmbientRevision,
    ] {
        let l = listing(&registry, &prefs, bg);
        let refs: Vec<&str> = l
            .providers
            .iter()
            .flat_map(|g| g.models.iter().map(|m| m.reference.as_str()))
            .collect();
        assert!(
            !refs.contains(&"openai/auto"),
            "{bg:?} must not list openai/auto"
        );
        assert!(
            !refs.contains(&"gemini/auto"),
            "{bg:?} must not list gemini/auto"
        );
        assert!(
            refs.contains(&"openai/gpt-5.6-sol"),
            "{bg:?} must include concrete openai/gpt-5.6-sol"
        );

        // (4) deepseek/x carries levels equal to function_model::levels_for_entry.
        let deepseek_row = l
            .providers
            .iter()
            .find(|g| g.provider == "deepseek")
            .unwrap()
            .models
            .iter()
            .find(|m| m.reference == "deepseek/x")
            .unwrap();
        let levels = deepseek_row
            .thinking
            .as_ref()
            .expect("deepseek/x must carry thinking levels")
            .levels
            .clone();
        assert!(!levels.is_empty());
        let expected_levels = crate::function_model::levels_for_entry(
            &registry,
            &registry.snapshot(),
            registry
                .snapshot()
                .iter()
                .find(|e| e.id == "deepseek/x")
                .unwrap(),
        );
        assert_eq!(levels, expected_levels);
    }

    // (3) & (5) Row statuses + display names + runs.
    let papyrus_group = writing
        .providers
        .iter()
        .find(|g| g.provider == "papyrus")
        .unwrap();
    assert_eq!(papyrus_group.name, "Papyrus local");
    assert_eq!(papyrus_group.runs, "this_computer");
    let dl_row = papyrus_group
        .models
        .iter()
        .find(|m| m.reference == "mistralrs/mistralrs-community/gemma-4-31B-it-UQFF")
        .unwrap();
    let expected_bytes =
        if crate::native_engine::selected() == crate::native_engine::NativeEngineKind::LlamaCpp {
            crate::llm::gguf_pin::GgufPin::shipped()
                .unwrap()
                .total_bytes
        } else {
            20_u64 * 1024 * 1024 * 1024
        };
    assert_eq!(dl_row.status, RowStatus::Download);
    assert_eq!(
        dl_row.status_detail,
        Some(json!({ "bytes": expected_bytes }))
    );

    let moonshot_group = writing
        .providers
        .iter()
        .find(|g| g.provider == "moonshot")
        .unwrap();
    assert_eq!(moonshot_group.name, "Moonshot");
    assert_eq!(moonshot_group.runs, "online");
    assert_eq!(moonshot_group.models[0].status, RowStatus::NeedsKey);
    assert_eq!(
        moonshot_group.models[0].status_detail,
        Some(json!({ "provider": "moonshot" }))
    );

    let ollama_group = writing
        .providers
        .iter()
        .find(|g| g.provider == "ollama")
        .unwrap();
    assert_eq!(ollama_group.runs, "this_computer");
    let ready_row = ollama_group
        .models
        .iter()
        .find(|m| m.reference == "ollama/ready-model")
        .unwrap();
    assert_eq!(ready_row.status, RowStatus::Ready);
    let unavailable_row = ollama_group
        .models
        .iter()
        .find(|m| m.reference == "ollama/unavailable-model")
        .unwrap();
    assert_eq!(unavailable_row.status, RowStatus::Unavailable);
    assert_eq!(
        unavailable_row.status_detail,
        Some(json!({ "reason": "Ollama daemon unreachable" }))
    );

    let xai_group = writing
        .providers
        .iter()
        .find(|g| g.provider == "xai")
        .unwrap();
    assert_eq!(xai_group.name, "xAI Grok");
    assert_eq!(xai_group.models[0].status, RowStatus::Ready);

    // UT-PAP-1097 (1) concrete choice with level resolves to that client with the level.
    let ds_choice = ModelChoice::new(
        ModelRef::parse("deepseek/x").unwrap(),
        None,
        Some("high".into()),
    )
    .unwrap();
    let ds_resolved = resolve::resolve(&registry, Function::Writing, &ds_choice, "hi", &[])
        .await
        .unwrap();
    let _ = ds_resolved.client.chat_tools(vec![], &[]).await.unwrap();
    assert_eq!(requests.lock().unwrap().as_slice(), &[Some("high".into())]);
    requests.lock().unwrap().clear();

    // (2) automatic writing choice with route sol & level high routes via automatic client.
    let auto_choice = ModelChoice::new(
        ModelRef::parse("openai/auto").unwrap(),
        Some("sol".into()),
        Some("high".into()),
    )
    .unwrap();
    let auto_resolved = resolve::resolve(&registry, Function::Writing, &auto_choice, "hi", &[])
        .await
        .unwrap();
    assert_eq!(auto_resolved.route.as_deref(), Some("sol"));
    assert_eq!(auto_resolved.thinking.as_deref(), Some("high"));
    assert_eq!(
        route_requests.lock().unwrap().as_slice(),
        &[TurnSelection {
            mode: "sol".into(),
            reasoning_effort: Some("high".into()),
        }]
    );
    route_requests.lock().unwrap().clear();

    // (3) same automatic choice for library_preparation is refused.
    let err = resolve::resolve(
        &registry,
        Function::LibraryPreparation,
        &auto_choice,
        "hi",
        &[],
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.reason, "This needs a specific model; choose one.");
    assert!(route_requests.lock().unwrap().is_empty());

    // (4) retired ref, entry without key, unoffered level refused without calling any client.
    let retired = ModelChoice::with_model(ModelRef::parse("retired/m7").unwrap());
    assert!(
        resolve::resolve(&registry, Function::Writing, &retired, "hi", &[])
            .await
            .is_err()
    );

    let no_key = ModelChoice::with_model(ModelRef::parse("moonshot/kimi").unwrap());
    let no_key_err = resolve::resolve(&registry, Function::Writing, &no_key, "hi", &[])
        .await
        .err()
        .unwrap();
    assert!(no_key_err.reason.contains("MOONSHOT_API_KEY missing"));

    let bad_level = ModelChoice::new(
        ModelRef::parse("ollama/ready-model").unwrap(),
        None,
        Some("high".into()),
    )
    .unwrap();
    assert!(
        resolve::resolve(&registry, Function::Writing, &bad_level, "hi", &[])
            .await
            .is_err()
    );
    assert!(requests.lock().unwrap().is_empty());

    // (5) Helper job for a document whose profile names `xai/grok-5` resolves to xai/grok-5
    // while registry's first available entry is `openai/auto`.
    let helper_choice = ModelChoice::with_model(ModelRef::parse("xai/grok-5").unwrap());
    let helper_resolved =
        resolve::resolve(&registry, Function::Writing, &helper_choice, "help", &[])
            .await
            .unwrap();
    assert_eq!(helper_resolved.entry.id, "xai/grok-5");
    assert_eq!(helper_resolved.entry.provider, "xai");
}

#[test]
fn provider_group_table_matches_specification() {
    assert_eq!(provider_group("mistralrs").id, "papyrus");
    assert_eq!(provider_group("prism").id, "papyrus");
    assert_eq!(provider_group("mistralrs").runs, "this_computer");
    assert_eq!(provider_group("ollama").runs, "this_computer");
    assert_eq!(display_name("openai"), "OpenAI");
    assert_eq!(display_name("anthropic"), "Anthropic Claude");
    assert_eq!(display_name("gemini"), "Google Gemini");
    assert_eq!(display_name("xai"), "xAI Grok");
    assert_eq!(display_name("deepseek"), "DeepSeek");
    assert_eq!(display_name("moonshot"), "Moonshot");
    assert_eq!(display_name("ollama-cloud"), "Ollama Cloud");
    assert_eq!(display_name("mistralrs"), "Papyrus local");
    assert_eq!(display_name("ollama"), "Ollama");
}

// CONFORMANCE: REQ-PAP-429 / UT-PAP-1096
// COUNTEREXAMPLE: A model or explicit route with offered thinking levels omits
// `default` in listing or resolves `choice.thinking == None` to `None` instead
// of its canonical default.
#[tokio::test]
async fn ut_pap_1096_explicit_thinking_defaults_and_resolve() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let route_requests = Arc::new(Mutex::new(Vec::new()));
    let make_client =
        |provider: &str, routed: Option<RoutedProviderCapabilities>| -> Arc<dyn LlmClient> {
            Arc::new(RecordingClient {
                provider: provider.into(),
                level: None,
                routed,
                requests: requests.clone(),
                route_requests: route_requests.clone(),
            })
        };
    let openai_router = make_client(
        "openai",
        Some(RoutedProviderCapabilities {
            automatic: true,
            models: vec![
                RoutedModelCapability {
                    mode: "luna".into(),
                    model: "gpt-5.6-luna".into(),
                    efforts: vec!["low".into(), "medium".into(), "high".into()],
                },
                RoutedModelCapability {
                    mode: "sol".into(),
                    model: "gpt-5.6-sol".into(),
                    efforts: vec!["low".into(), "high".into()],
                },
            ],
        }),
    );
    let gemini_router = make_client(
        "gemini",
        Some(RoutedProviderCapabilities {
            automatic: true,
            models: vec![RoutedModelCapability {
                mode: "argon".into(),
                model: "gemini-4-argon".into(),
                efforts: vec!["low".into(), "medium".into(), "high".into()],
            }],
        }),
    );
    let rows = vec![
        entry_for(
            "openai",
            "openai/auto",
            "openai-auto-router",
            Some(openai_router),
            None,
        ),
        entry_for(
            "openai",
            "openai/gpt-5.6-sol",
            "gpt-5.6-sol",
            Some(make_client("openai", None)),
            None,
        ),
        entry_for(
            "gemini",
            "gemini/auto",
            "gemini-auto-router",
            Some(gemini_router),
            None,
        ),
        entry_for(
            "deepseek",
            "deepseek/x",
            "x",
            Some(make_client("deepseek", None)),
            None,
        ),
        entry_for(
            "xai",
            "xai/grok-5",
            "grok-5",
            Some(make_client("xai", None)),
            None,
        ),
        entry_for(
            "ollama",
            "ollama/ready-model",
            "ready-model",
            Some(make_client("ollama", None)),
            None,
        ),
    ];
    let (entries, configs): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let dir = tempfile::tempdir().unwrap();
    let registry = Arc::new(ModelRegistry::configured(entries, configs));
    registry.load_catalogue_for_tests("deepseek", &["x"]);
    registry.load_catalogue_for_tests("xai", &["grok-5"]);
    registry.load_catalogue_for_tests("openai", &[]);
    registry.load_catalogue_for_tests("gemini", &[]);
    registry.refresh_routed().await;

    let prefs = UiPreferenceStore::open(dir.path());
    let writing = listing(&registry, &prefs, Function::Writing);
    let openai_auto = writing
        .providers
        .iter()
        .find(|p| p.provider == "openai")
        .unwrap()
        .models
        .iter()
        .find(|m| m.reference == "openai/auto")
        .unwrap();
    let routes = openai_auto.routes.as_ref().unwrap();
    assert_eq!(
        routes
            .iter()
            .find(|r| r.mode == "luna")
            .unwrap()
            .default
            .as_deref(),
        Some("medium")
    );
    assert_eq!(
        routes
            .iter()
            .find(|r| r.mode == "sol")
            .unwrap()
            .default
            .as_deref(),
        Some("low")
    );
    let gemini_auto = writing
        .providers
        .iter()
        .find(|p| p.provider == "gemini")
        .unwrap()
        .models
        .iter()
        .find(|m| m.reference == "gemini/auto")
        .unwrap();
    assert_eq!(
        gemini_auto.routes.as_ref().unwrap()[0].default.as_deref(),
        Some("high")
    );
    let deepseek_row = writing
        .providers
        .iter()
        .find(|p| p.provider == "deepseek")
        .unwrap()
        .models[0]
        .clone();
    assert_eq!(deepseek_row.thinking.as_ref().unwrap().default, "max");

    // Resolve with omitted thinking across automatic, explicit routes, concrete routed & direct.
    let auto_mode = resolve::resolve(
        &registry,
        Function::Writing,
        &ModelChoice::with_model(ModelRef::parse("openai/auto").unwrap()),
        "hi",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(auto_mode.thinking, None);

    let luna_mode = resolve::resolve(
        &registry,
        Function::Writing,
        &ModelChoice::new(
            ModelRef::parse("openai/auto").unwrap(),
            Some("luna".into()),
            None,
        )
        .unwrap(),
        "hi",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(luna_mode.thinking.as_deref(), Some("medium"));

    let argon_mode = resolve::resolve(
        &registry,
        Function::Writing,
        &ModelChoice::new(
            ModelRef::parse("gemini/auto").unwrap(),
            Some("argon".into()),
            None,
        )
        .unwrap(),
        "hi",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(argon_mode.thinking.as_deref(), Some("high"));

    let concrete_routed = resolve::resolve(
        &registry,
        Function::LibraryPreparation,
        &ModelChoice::with_model(ModelRef::parse("openai/gpt-5.6-sol").unwrap()),
        "hi",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(concrete_routed.thinking.as_deref(), Some("low"));

    let deepseek_resolved = resolve::resolve(
        &registry,
        Function::Writing,
        &ModelChoice::with_model(ModelRef::parse("deepseek/x").unwrap()),
        "hi",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(deepseek_resolved.thinking.as_deref(), Some("max"));
    let _ = deepseek_resolved
        .client
        .chat_tools(vec![], &[])
        .await
        .unwrap();
    assert_eq!(requests.lock().unwrap().as_slice(), &[Some("max".into())]);
    requests.lock().unwrap().clear();

    let ollama_resolved = resolve::resolve(
        &registry,
        Function::Writing,
        &ModelChoice::with_model(ModelRef::parse("ollama/ready-model").unwrap()),
        "hi",
        &[],
    )
    .await
    .unwrap();
    assert_eq!(ollama_resolved.thinking, None);
    let _ = ollama_resolved
        .client
        .chat_tools(vec![], &[])
        .await
        .unwrap();
    assert_eq!(requests.lock().unwrap().as_slice(), &[None]);

    assert_eq!(
        route_requests.lock().unwrap().as_slice(),
        &[
            TurnSelection {
                mode: "automatic".into(),
                reasoning_effort: None
            },
            TurnSelection {
                mode: "luna".into(),
                reasoning_effort: Some("medium".into())
            },
            TurnSelection {
                mode: "argon".into(),
                reasoning_effort: Some("high".into())
            },
            TurnSelection {
                mode: "sol".into(),
                reasoning_effort: Some("low".into())
            },
        ]
    );
}

// CONFORMANCE: REQ-PAP-353 / UT-PAP-650
// COUNTEREXAMPLE: unconfigured `ollama-cloud` entries remain visible in
// `GET /api/models?function=writing` when `PAPYRUS_OLLAMA_API_KEY` is absent.
#[tokio::test]
async fn ut_pap_650_unconfigured_ollama_cloud_hidden_from_listing() {
    let cfg = LlmConfig {
        provider: "ollama-cloud".into(),
        model: "gpt-oss:120b".into(),
        url: "https://ollama.com".into(),
        inference_geo: None,
        api_key_env: Some("PAPYRUS_TEST_UNCONFIGURED_OLLAMA_CLOUD_KEY".into()),
        api_key: None,
        web_search: false,
        thinking_level: None,
        chaining: false,
        context_window: None,
        file_upload: None,
        native: None,
        tool_loop: ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 4,
            max_stale_reads: 8,
            max_no_progress_writes: 5,
            max_request_chars: 0,
        },
    };
    let unconfigured = ModelEntry {
        id: "ollama-cloud/gpt-oss:120b".into(),
        label: "gpt-oss 120b".into(),
        client: None,
        unavailable_reason: Some(
            "API key missing: PAPYRUS_TEST_UNCONFIGURED_OLLAMA_CLOUD_KEY".into(),
        ),
        tool_loop: cfg.tool_loop,
        file_upload: None,
        provider: "ollama-cloud".into(),
        web_search: false,
        blurb: None,
    };
    let registry_no_key = ModelRegistry::configured(vec![unconfigured.clone()], vec![cfg.clone()]);
    assert!(!registry_no_key.ollama_cloud_configured());
    let tmp = tempfile::tempdir().unwrap();
    let prefs = UiPreferenceStore::open(tmp.path());
    let empty_listing = listing(&Arc::new(registry_no_key), &prefs, Function::Writing);
    assert!(
        empty_listing.providers.is_empty(),
        "unconfigured ollama-cloud models must be omitted"
    );

    let configured = ModelEntry {
        client: Some(Arc::new(RecordingClient {
            provider: "ollama-cloud".into(),
            level: None,
            routed: None,
            requests: Arc::new(Mutex::new(Vec::new())),
            route_requests: Arc::new(Mutex::new(Vec::new())),
        })),
        unavailable_reason: None,
        ..unconfigured
    };
    let registry_with_key = ModelRegistry::configured(vec![configured], vec![cfg]);
    assert!(registry_with_key.ollama_cloud_configured());
    let populated = listing(&Arc::new(registry_with_key), &prefs, Function::Writing);
    assert_eq!(populated.providers.len(), 1);
    assert_eq!(populated.providers[0].provider, "ollama-cloud");
    assert_eq!(populated.providers[0].models.len(), 1);
}

// CONFORMANCE: REQ-PAP-463 / UT-PAP-1239
// COUNTEREXAMPLE: a lent model reports local: true, leaks across identities,
// or silently substitutes another provider/model when exhausted or revoked.
#[tokio::test]
async fn ut_pap_1239_lent_model_selection_isolation_and_provenance() {
    let tmp = tempfile::tempdir().unwrap();
    let alice = Arc::new(
        crate::ledger::identity::NodeIdentity::load_or_generate(
            &tmp.path().join("alice").join("identity.key"),
        )
        .unwrap(),
    );
    let bob = Arc::new(
        crate::ledger::identity::NodeIdentity::load_or_generate(
            &tmp.path().join("bob").join("identity.key"),
        )
        .unwrap(),
    );
    let alice_store = Arc::new(crate::key_leases::KeyLeaseStore::open(
        &tmp.path().join("alice"),
    ));
    let bob_store = Arc::new(crate::key_leases::KeyLeaseStore::open(
        &tmp.path().join("bob"),
    ));
    let prefs = UiPreferenceStore::open(tmp.path());

    assert_eq!(
        crate::config::serving_origin("lent"),
        Some(crate::config::Origin {
            display: "Lent by peer",
            local: false,
        })
    );
    assert_eq!(
        providers::provider_group("lent"),
        providers::ProviderGroupInfo {
            id: std::borrow::Cow::Borrowed("lent"),
            name: std::borrow::Cow::Borrowed("Lent by peers"),
            runs: "online",
        }
    );

    let active_lease = crate::key_leases::BorrowedKeyLease {
        lease_id: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        lender_fingerprint: "11".repeat(32),
        lender_name: "Dr. Lender".into(),
        borrower_fingerprint: alice.fingerprint(),
        provider: "xai".into(),
        endpoint: "https://eu-west-1.api.x.ai/v1/chat/completions".into(),
        endpoint_host: "eu-west-1.api.x.ai".into(),
        custom_endpoint: false,
        inference_geo: None,
        allowed_models: vec!["grok-3".into()],
        max_turns: 4,
        turns_used: 1,
        input_tokens: 0,
        output_tokens: 0,
        total_tokens: 0,
        allow_web_search: true,
        allow_file_uploads: false,
        max_output_tokens: None,
        status: crate::key_leases::KeyLeaseStatus::Active,
        accepted_at_ms: crate::key_leases::now_ms(),
        expires_ms: crate::key_leases::now_ms() + 600_000,
        store_origin: "https://store.papyrusapp.net".into(),
        disclosure_acknowledged: true,
        share_p2p: Some(crate::key_leases::ShareP2p {
            iv_b64: "AAAAAAAAAAAAAAAA".into(),
            ct_b64: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        }),
        received_via_p2p: false,
    };
    let revoked_lease = crate::key_leases::BorrowedKeyLease {
        lease_id: "BBBBBBBBBBBBBBBBBBBBBB".into(),
        allowed_models: vec!["gpt-5.4".into()],
        status: crate::key_leases::KeyLeaseStatus::Revoked,
        ..active_lease.clone()
    };

    let registry = Arc::new(ModelRegistry::fixed(vec![]));
    registry.sync_borrowed_leases(
        &[active_lease.clone(), revoked_lease],
        alice.clone(),
        alice_store,
        None,
    );

    let list = listing(&registry, &prefs, Function::Writing);
    let lent_group = list
        .providers
        .iter()
        .find(|p| p.provider == "lent")
        .expect("lent group present");
    assert_eq!(lent_group.name, "Lent by peers");
    assert_eq!(lent_group.runs, "online");
    assert_eq!(lent_group.models.len(), 2);
    assert_eq!(lent_group.models[0].status, functions::RowStatus::Ready);
    assert!(lent_group.models[0].label.contains("Lent by Dr. Lender"));
    assert!(lent_group.models[0].label.contains("3/4 turns"));
    assert!(lent_group.models[0]
        .description
        .as_deref()
        .is_some_and(|d| d.contains("eu-west-1.api.x.ai") && d.contains("Europe (EU)")));
    assert!(lent_group.models[0].capabilities.web_search);
    assert_eq!(
        lent_group.models[1].status,
        functions::RowStatus::Unavailable
    );

    // Active lent choice prepares cleanly; revoked lent choice refuses without substitution.
    let active_choice =
        ModelChoice::with_model(ModelRef::parse("lent/AAAAAAAAAAAAAAAAAAAAAA:grok-3").unwrap());
    assert!(resolve::prepare_choice(&registry, Function::Writing, &active_choice).is_ok());

    let revoked_choice =
        ModelChoice::with_model(ModelRef::parse("lent/BBBBBBBBBBBBBBBBBBBBBB:gpt-5.4").unwrap());
    let err = match resolve::prepare_choice(&registry, Function::Writing, &revoked_choice) {
        Ok(_) => panic!("revoked choice must fail"),
        Err(err) => err,
    };
    assert!(err.reason.contains("Revoked"));

    // Identity switch clears Alice's lent entries when Bob has none.
    registry.sync_borrowed_leases(&[], bob, bob_store, None);
    let bob_list = listing(&registry, &prefs, Function::Writing);
    assert!(bob_list.providers.iter().all(|p| p.provider != "lent"));
    assert!(resolve::prepare_choice(&registry, Function::Writing, &active_choice).is_err());
}
