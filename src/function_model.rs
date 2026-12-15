//! REQ-PAP-404 / DET-PAP-407 (issue #1615): the model of a function that has
//! its own model choice in Settings (ambient feedback, ambient revision,
//! Library preparation), with its thinking level, and the one place that turns
//! such a choice into the client that carries the level.
use crate::llm::{LlmClient, RoutedModelCapability};
use crate::model_registry::{ModelEntry, ModelRegistry};
#[cfg(test)]
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FunctionModel {
    pub(crate) provider: String,
    pub(crate) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thinking: Option<String>,
}

const ROUTED: [&str; 3] = ["openai", "anthropic", "gemini"];

fn concrete<'a>(
    models: &ModelRegistry,
    entries: &'a [ModelEntry],
    provider: &str,
    id: &str,
) -> Option<&'a ModelEntry> {
    entries
        .iter()
        .find(|e| e.id == id && e.provider == provider && !models.hosted_automatic(e))
}

/// DET-PAP-407: a discovered `"{provider}/{model}"` choice of a provider that
/// routes among its models, with the automatic entry's client and the route
/// that names this model.
pub(crate) fn routed_entry_for_concrete(
    models: &ModelRegistry,
    entries: &[ModelEntry],
    provider: &str,
    id: &str,
) -> Option<(Option<Arc<dyn LlmClient>>, RoutedModelCapability)> {
    if !ROUTED.contains(&provider) {
        return None;
    }
    let model = id.strip_prefix(provider)?.strip_prefix('/')?;
    entries
        .iter()
        .filter(|e| e.provider == provider && models.hosted_automatic(e))
        .find_map(|automatic| {
            let capabilities = models.routed_capabilities(&automatic.id)?.ok()??;
            let route = capabilities.models.into_iter().find(|r| r.model == model)?;
            Some((automatic.client.clone(), route))
        })
}

/// The levels the composer offers for this model, which are the levels this
/// function may choose. Empty when the model takes no level.
/// REQ-PAP-428 / DET-PAP-435: discovered rows carry their provider vocabulary
/// levels whenever their client supports them.
pub(crate) fn levels_for_entry(
    models: &ModelRegistry,
    entries: &[ModelEntry],
    entry: &ModelEntry,
) -> Vec<String> {
    if let Some((_, route)) = routed_entry_for_concrete(models, entries, &entry.provider, &entry.id)
    {
        return route.efforts;
    }
    if ROUTED.contains(&entry.provider.as_str())
        && entries
            .iter()
            .any(|e| e.provider == entry.provider && models.hosted_automatic(e))
    {
        return Vec::new();
    }
    let Some(client) = entry.client.as_ref() else {
        return Vec::new();
    };
    let spec = client
        .local_thinking()
        .or_else(|| crate::http::providers::composer_thinking(&entry.provider));
    let levels: Vec<String> = spec
        .as_ref()
        .and_then(|spec| spec["levels"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|level| level.as_str().map(str::to_owned))
        .collect();
    // A level is offered only where the client can actually take one.
    match levels.first() {
        Some(first) if client.with_thinking_override(Some(first)).is_some() => levels,
        _ => Vec::new(),
    }
}

fn canonical_default(
    provider: &str,
    configured: Option<&str>,
    levels: &[String],
) -> Option<String> {
    if levels.is_empty() {
        return None;
    }
    if let Some(level) = configured {
        if levels.iter().any(|l| l == level) {
            return Some(level.to_owned());
        }
    }
    if let Some(vocab) = crate::llm::thinking::vocabulary(provider) {
        let default = vocab.default.as_str();
        if levels.iter().any(|l| l == default) {
            return Some(default.to_owned());
        }
    }
    levels.first().cloned()
}

pub(crate) fn default_effort_for_route(provider: &str, efforts: &[String]) -> Option<String> {
    canonical_default(provider, None, efforts)
}

pub(crate) fn default_level_for_entry(
    models: &ModelRegistry,
    entries: &[ModelEntry],
    entry: &ModelEntry,
    levels: &[String],
) -> Option<String> {
    if levels.is_empty() {
        return None;
    }
    if let Some((_, route)) = routed_entry_for_concrete(models, entries, &entry.provider, &entry.id)
    {
        return default_effort_for_route(&entry.provider, &route.efforts);
    }
    let configured = models.configured_thinking_level(entry);
    let client_default = entry
        .client
        .as_ref()
        .and_then(|client| {
            client
                .local_thinking()
                .or_else(|| crate::http::providers::composer_thinking(&entry.provider))
        })
        .and_then(|spec| spec["default"].as_str().map(str::to_owned));
    canonical_default(
        &entry.provider,
        configured.as_deref().or(client_default.as_deref()),
        levels,
    )
}

pub(crate) fn levels(
    models: &ModelRegistry,
    entries: &[ModelEntry],
    entry: &ModelEntry,
) -> Vec<String> {
    levels_for_entry(models, entries, entry)
}

/// The `thinking` member of a Settings choice: `{levels}` or `null`.
pub(crate) fn projection(
    models: &ModelRegistry,
    entries: &[ModelEntry],
    entry: &ModelEntry,
) -> Value {
    let levels = levels(models, entries, entry);
    if levels.is_empty() {
        Value::Null
    } else {
        json!({ "levels": levels })
    }
}

/// DET-PAP-407: refuse a level the chosen model does not offer. `unchanged`
/// accepts a saved choice as it is, as an unchanged model is accepted.
pub(crate) fn validate(
    models: &ModelRegistry,
    key: &str,
    provider: &str,
    id: &str,
    thinking: Option<&str>,
    unchanged: bool,
) -> Result<(), String> {
    let Some(level) = thinking else { return Ok(()) };
    if unchanged {
        return Ok(());
    }
    let entries = models.snapshot();
    let offered = concrete(models, &entries, provider, id)
        .map(|entry| levels(models, &entries, entry))
        .unwrap_or_default();
    if offered.iter().any(|l| l == level) {
        Ok(())
    } else {
        Err(format!("{key}: choose a thinking level this model offers"))
    }
}

/// Whether `client` can be attempted at all: a concrete catalogue choice with
/// a client (for a routed choice, its router's). Calls no provider.
pub(crate) fn available(models: &ModelRegistry, provider: &str, id: &str) -> bool {
    let entries = models.snapshot();
    let Some(entry) = concrete(models, &entries, provider, id) else {
        return false;
    };
    match routed_entry_for_concrete(models, &entries, provider, id) {
        Some((automatic, _)) => automatic.is_some(),
        None => entry.client.is_some(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::llm::{
        ChatRequest, LlmError, ModelRoute, ResolvedTurn, RoutedProviderCapabilities, TokenStream,
        TurnRouteRequest, TurnSelection,
    };
    use std::sync::Mutex;

    /// Records every level and route it is asked for.
    #[derive(Default)]
    struct Recorder {
        provider: String,
        level: Option<String>,
        overrides: Arc<Mutex<Vec<Option<String>>>>,
        routes: Arc<Mutex<Vec<TurnSelection>>>,
        routed: Option<RoutedProviderCapabilities>,
    }

    #[async_trait::async_trait]
    impl LlmClient for Recorder {
        fn name(&self) -> String {
            format!("{}:{:?}", self.provider, self.level)
        }
        async fn chat_stream(&self, _request: ChatRequest) -> Result<TokenStream, LlmError> {
            Err(LlmError::Protocol("not used".into()))
        }
        fn with_thinking_override(&self, level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
            if self.provider == "ollama" {
                return None;
            }
            self.overrides
                .lock()
                .unwrap()
                .push(level.map(str::to_owned));
            Some(Arc::new(Recorder {
                provider: self.provider.clone(),
                level: level.map(str::to_owned),
                ..Default::default()
            }))
        }
        async fn routed_capabilities(
            &self,
        ) -> Result<Option<RoutedProviderCapabilities>, LlmError> {
            Ok(self.routed.clone())
        }
        async fn resolve_turn(
            &self,
            request: TurnRouteRequest,
        ) -> Result<Option<ResolvedTurn>, LlmError> {
            if self.routed.is_none() {
                return Ok(None);
            }
            self.routes.lock().unwrap().push(request.selection.clone());
            Ok(Some(ResolvedTurn {
                client: Arc::new(Recorder {
                    provider: "openai-bound".into(),
                    level: request.selection.reasoning_effort.clone(),
                    ..Default::default()
                }),
                route: ModelRoute {
                    provider: "openai".into(),
                    policy: "test".into(),
                    mode: request.selection.mode.clone(),
                    router_model: None,
                    selected_model: "gpt-5.6-sol".into(),
                    reasoning_effort: "test".into(),
                    insight_used: false,
                    fallback: None,
                },
                router_usage: None,
                compaction_called: false,
                compaction_usage: None,
            }))
        }
    }

    fn entry(
        provider: &str,
        id: &str,
        model: &str,
        client: Arc<dyn LlmClient>,
    ) -> (ModelEntry, crate::config::LlmConfig) {
        let tool_loop = crate::config::ToolLoopConfig {
            max_iterations: 0,
            max_identical_calls: 0,
            max_stale_reads: 0,
            max_no_progress_writes: 0,
            max_request_chars: 0,
        };
        (
            ModelEntry {
                id: id.into(),
                label: id.into(),
                client: Some(client),
                unavailable_reason: None,
                tool_loop,
                file_upload: None,
                provider: provider.into(),
                web_search: false,
                blurb: None,
            },
            crate::config::LlmConfig {
                provider: provider.into(),
                model: model.into(),
                url: "http://127.0.0.1:9".into(),
                inference_geo: None,
                api_key_env: None,
                api_key: None,
                web_search: false,
                context_window: None,
                thinking_level: None,
                chaining: false,
                file_upload: None,
                native: None,
                tool_loop,
            },
        )
    }

    /// A registry with a DeepSeek `d` (levels none, low, high, max), Gemini
    /// `g`, Moonshot `k`, Ollama `o`, a discovered `deepseek/x`, and an OpenAI
    /// router whose `sol` route is `openai/gpt-5.6-sol` with low and high.
    pub(crate) struct Fixture {
        pub(crate) models: ModelRegistry,
        overrides: Arc<Mutex<Vec<Option<String>>>>,
        routes: Arc<Mutex<Vec<TurnSelection>>>,
    }

    pub(crate) async fn fixture() -> Fixture {
        let overrides = Arc::new(Mutex::new(Vec::new()));
        let routes = Arc::new(Mutex::new(Vec::new()));
        let plain = |provider: &str| -> Arc<dyn LlmClient> {
            Arc::new(Recorder {
                provider: provider.into(),
                overrides: overrides.clone(),
                ..Default::default()
            })
        };
        let router: Arc<dyn LlmClient> = Arc::new(Recorder {
            provider: "openai".into(),
            routes: routes.clone(),
            routed: Some(RoutedProviderCapabilities {
                automatic: true,
                models: vec![RoutedModelCapability {
                    mode: "sol".into(),
                    model: "gpt-5.6-sol".into(),
                    efforts: vec!["low".into(), "high".into()],
                }],
            }),
            ..Default::default()
        });
        let rows = vec![
            entry("deepseek", "deepseek/d", "d", plain("deepseek")),
            entry("gemini", "gemini/g", "gemini-4.8-flash", plain("gemini")),
            entry("moonshot", "moonshot/k", "k", plain("moonshot")),
            entry("ollama", "ollama/o", "o", plain("ollama")),
            entry("deepseek", "deepseek/x", "x", plain("deepseek")),
            entry("openai", "openai/auto", "openai-auto-router", router),
            entry(
                "openai",
                "openai/gpt-5.6-sol",
                "gpt-5.6-sol",
                plain("openai"),
            ),
            entry("openai", "openai/other", "other", plain("openai")),
        ];
        let (entries, configs) = rows.into_iter().unzip();
        let models = ModelRegistry::configured(entries, configs);
        models.load_catalogue_for_tests("deepseek", &["d", "x"]);
        models.load_catalogue_for_tests("gemini", &["gemini-4.8-flash"]);
        models.load_catalogue_for_tests("moonshot", &["k"]);
        models.load_catalogue_for_tests("openai", &["gpt-5.6-sol", "other"]);
        models.refresh_routed().await;
        Fixture {
            models,
            overrides,
            routes,
        }
    }

    fn levels_of(models: &ModelRegistry, id: &str) -> Vec<String> {
        let entries = models.snapshot();
        let entry = entries.iter().find(|e| e.id == id).unwrap();
        levels(models, &entries, entry)
    }

    #[test]
    fn ut_pap_981_selection_round_trips_its_level() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
        // COUNTEREXAMPLE: a saved choice without a level fails to read, an
        // Automatic choice is stored with a level, or a level is dropped.
        let old: FunctionModel =
            serde_json::from_str(r#"{"provider":"deepseek","id":"d"}"#).unwrap();
        assert_eq!(old.thinking, None);
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"provider":"deepseek","id":"d"}"#
        );
        let text = r#"{"provider":"deepseek","id":"d","thinking":"high"}"#;
        let chosen: FunctionModel = serde_json::from_str(text).unwrap();
        assert_eq!(chosen.thinking.as_deref(), Some("high"));
        assert_eq!(serde_json::to_string(&chosen).unwrap(), text);
        assert!(
            serde_json::from_str::<FunctionModel>(r#"{"provider":"d","id":"d","effort":"x"}"#)
                .is_err()
        );
    }

    #[tokio::test]
    async fn ut_pap_981_levels_follow_the_composer() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
        // COUNTEREXAMPLE: a model offering levels in the composer offers none
        // here, a model without levels offers some, or a routed model offers
        // levels its provider does not list for it.
        let f = fixture().await;
        for (id, provider) in [
            ("deepseek/d", "deepseek"),
            ("gemini/g", "gemini"),
            ("moonshot/k", "moonshot"),
            ("deepseek/x", "deepseek"),
        ] {
            let expected: Vec<String> = crate::http::providers::composer_thinking(provider)
                .unwrap()["levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(levels_of(&f.models, id), expected, "{id}");
        }
        assert!(levels_of(&f.models, "ollama/o").is_empty());
        assert_eq!(levels_of(&f.models, "openai/gpt-5.6-sol"), ["low", "high"]);
        assert!(levels_of(&f.models, "openai/other").is_empty());
        let entries = f.models.snapshot();
        let sol = entries
            .iter()
            .find(|e| e.id == "openai/gpt-5.6-sol")
            .unwrap();
        assert_eq!(
            projection(&f.models, &entries, sol),
            json!({"levels": ["low", "high"]})
        );
        let ollama = entries.iter().find(|e| e.id == "ollama/o").unwrap();
        assert_eq!(projection(&f.models, &entries, ollama), Value::Null);
    }

    #[tokio::test]
    async fn ut_pap_981_only_offered_levels_are_saved() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
        // COUNTEREXAMPLE: an unoffered level is accepted, Automatic is refused,
        // or an unchanged saved level is refused once the model stops offering it.
        let f = fixture().await;
        for level in ["low", "high"] {
            validate(
                &f.models,
                "k",
                "openai",
                "openai/gpt-5.6-sol",
                Some(level),
                false,
            )
            .unwrap();
        }
        validate(&f.models, "k", "openai", "openai/gpt-5.6-sol", None, false).unwrap();
        let error = validate(
            &f.models,
            "ambient.feedback_model",
            "openai",
            "openai/gpt-5.6-sol",
            Some("max"),
            false,
        )
        .unwrap_err();
        assert_eq!(
            error,
            "ambient.feedback_model: choose a thinking level this model offers"
        );
        assert!(validate(&f.models, "k", "ollama", "ollama/o", Some("low"), false).is_err());
        validate(
            &f.models,
            "k",
            "openai",
            "openai/gpt-5.6-sol",
            Some("max"),
            true,
        )
        .unwrap();
    }

    #[tokio::test]
    async fn ut_pap_981_the_chosen_level_is_the_one_sent() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
        // COUNTEREXAMPLE: the level is ignored, Automatic sends a level, an
        // OpenAI choice is not bound through its route, or an unknown id runs.
        use crate::model_selection::{resolve, Function, ModelChoice, ModelRef};
        let f = fixture().await;
        let choice = |id: &str, thinking: Option<&str>| ModelChoice {
            model: ModelRef::parse(id).unwrap(),
            route: None,
            thinking: thinking.map(str::to_owned),
        };
        let low = resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("deepseek/d", Some("low")),
            "",
            &[],
        )
        .await
        .unwrap()
        .client;
        assert_eq!(low.name(), r#"deepseek:Some("low")"#);
        let canonical_deepseek = resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("deepseek/d", None),
            "",
            &[],
        )
        .await
        .unwrap()
        .client;
        assert_eq!(canonical_deepseek.name(), r#"deepseek:Some("max")"#);
        assert_eq!(
            *f.overrides.lock().unwrap().last().unwrap(),
            Some("max".to_owned())
        );
        assert!(resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("deepseek/d", Some("medium")),
            "",
            &[],
        )
        .await
        .is_err());
        let sol = resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("openai/gpt-5.6-sol", Some("high")),
            "",
            &[],
        )
        .await
        .unwrap()
        .client;
        assert_eq!(sol.name(), r#"openai-bound:Some("high")"#);
        resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("openai/gpt-5.6-sol", None),
            "",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            *f.routes.lock().unwrap(),
            [
                TurnSelection {
                    mode: "sol".into(),
                    reasoning_effort: Some("high".into())
                },
                TurnSelection {
                    mode: "sol".into(),
                    reasoning_effort: Some("low".into())
                },
            ]
        );
        assert!(resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("openai/auto", None),
            "",
            &[],
        )
        .await
        .is_err());
        assert!(resolve(
            &f.models,
            Function::LibraryPreparation,
            &choice("xai/gone", None),
            "",
            &[],
        )
        .await
        .is_err());
        assert!(available(&f.models, "openai", "openai/gpt-5.6-sol"));
        assert!(!available(&f.models, "xai", "xai/gone"));
    }
}
