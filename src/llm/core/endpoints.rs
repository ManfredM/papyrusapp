//! REQ-PAP-465 / DET-PAP-489 (issue #2335): curated official global and
//! regional endpoints for multi-region cloud AI providers. Arbitrary URLs
//! and single-endpoint/local providers are never admitted.
use std::collections::BTreeMap;

use crate::ui_preferences::UiPreferenceStore;

/// Interface preference storing sparse non-global region choices per provider.
pub const PREFERENCE_KEY: &str = "papyrus-provider-endpoints";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointOption {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub inference_geo: Option<&'static str>,
    pub chat_completions_path: &'static str,
}

const OPENAI_OPTIONS: &[EndpointOption] = &[
    EndpointOption {
        id: "global",
        label: "Global",
        base_url: "https://api.openai.com",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "us",
        label: "United States",
        base_url: "https://us.api.openai.com",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "eu",
        label: "Europe",
        base_url: "https://eu.api.openai.com",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "au",
        label: "Australia",
        base_url: "https://au.api.openai.com",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "in",
        label: "India",
        base_url: "https://in.api.openai.com",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "jp",
        label: "Japan",
        base_url: "https://jp.api.openai.com",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
];

const XAI_OPTIONS: &[EndpointOption] = &[
    EndpointOption {
        id: "global",
        label: "Global",
        base_url: "https://api.x.ai",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "us",
        label: "United States",
        base_url: "https://us.api.x.ai",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "eu",
        label: "Europe (EU)",
        base_url: "https://eu-west-1.api.x.ai",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
];

const ANTHROPIC_OPTIONS: &[EndpointOption] = &[
    EndpointOption {
        id: "global",
        label: "Global",
        base_url: "https://api.anthropic.com",
        inference_geo: None,
        chat_completions_path: "/v1/messages",
    },
    EndpointOption {
        id: "us",
        label: "United States",
        base_url: "https://api.anthropic.com",
        inference_geo: Some("us"),
        chat_completions_path: "/v1/messages",
    },
];

const MOONSHOT_OPTIONS: &[EndpointOption] = &[
    EndpointOption {
        id: "global",
        label: "Global",
        base_url: "https://api.moonshot.ai",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
    EndpointOption {
        id: "cn",
        label: "China",
        base_url: "https://api.moonshot.cn",
        inference_geo: None,
        chat_completions_path: "/v1/chat/completions",
    },
];

pub fn options_for(provider: &str) -> &'static [EndpointOption] {
    match provider {
        "openai" => OPENAI_OPTIONS,
        "xai" => XAI_OPTIONS,
        "anthropic" => ANTHROPIC_OPTIONS,
        "moonshot" => MOONSHOT_OPTIONS,
        _ => &[],
    }
}

pub fn supported(provider: &str) -> bool {
    !options_for(provider).is_empty()
}

pub fn option(provider: &str, region_id: &str) -> Option<&'static EndpointOption> {
    options_for(provider).iter().find(|opt| opt.id == region_id)
}

pub fn is_official_url(provider: &str, url: &str) -> bool {
    let trimmed = url.trim_end_matches('/');
    options_for(provider)
        .iter()
        .any(|opt| opt.base_url.eq_ignore_ascii_case(trimmed))
}

/// Parse and validate `papyrus-provider-endpoints`. Absent (`None`) means all
/// providers use Global. Only sparse JSON objects mapping supported
/// multi-region provider IDs to non-global region IDs are admitted.
pub fn parse(value: Option<&str>) -> Result<BTreeMap<String, String>, String> {
    let Some(text) = value else {
        return Ok(BTreeMap::new());
    };
    let parsed: serde_json::Value = serde_json::from_str(text).map_err(|_| {
        format!("{PREFERENCE_KEY} must be a JSON object mapping providers to regions")
    })?;
    let Some(object) = parsed.as_object() else {
        return Err(format!(
            "{PREFERENCE_KEY} must be a JSON object mapping providers to regions"
        ));
    };
    let mut map = BTreeMap::new();
    for (provider, val) in object {
        if !supported(provider) {
            return Err(format!(
                "{PREFERENCE_KEY} names an unsupported provider: {provider}"
            ));
        }
        let Some(region) = val.as_str() else {
            return Err(format!(
                "{PREFERENCE_KEY} region for {provider} must be a string"
            ));
        };
        if region == "global" {
            return Err(format!(
                "{PREFERENCE_KEY} must omit '{provider}' instead of storing 'global'"
            ));
        }
        if option(provider, region).is_none() {
            return Err(format!(
                "{PREFERENCE_KEY} names an unknown region '{region}' for {provider}"
            ));
        }
        map.insert(provider.clone(), region.to_owned());
    }
    Ok(map)
}

pub(crate) fn selected_map(store: &UiPreferenceStore) -> BTreeMap<String, String> {
    store
        .all()
        .ok()
        .and_then(|values| parse(values.get(PREFERENCE_KEY).map(String::as_str)).ok())
        .unwrap_or_default()
}

pub(crate) fn selected_region(store: &UiPreferenceStore, provider: &str) -> Option<String> {
    selected_map(store).get(provider).cloned()
}

pub(crate) fn selected_option(
    store: &UiPreferenceStore,
    provider: &str,
) -> Option<&'static EndpointOption> {
    let options = options_for(provider);
    if options.is_empty() {
        return None;
    }
    selected_region(store, provider)
        .and_then(|region| option(provider, &region))
        .or_else(|| option(provider, "global"))
}

/// Apply a selected region onto an `LlmConfig`. Preserves custom non-official
/// deployment or loopback test URLs while applying official regional URLs or
/// Anthropic `inference_geo`.
pub fn apply_to_config(config: &mut crate::config::LlmConfig, region_id: Option<&str>) {
    config.inference_geo = None;
    let Some(opt) = region_id
        .filter(|r| *r != "global")
        .and_then(|r| option(&config.provider, r))
    else {
        return;
    };
    if let Some(geo) = opt.inference_geo {
        config.inference_geo = Some(geo.to_owned());
    } else if is_official_url(&config.provider, &config.url) {
        config.url = opt.base_url.to_owned();
    }
}

pub(crate) fn origin_display(
    provider: &str,
    base_display: &str,
    store: &UiPreferenceStore,
) -> String {
    if let Some(region) = selected_region(store, provider) {
        if let Some(opt) = option(provider, &region) {
            return format!("{base_display} · {}", opt.label);
        }
    }
    base_display.to_owned()
}

pub(crate) fn upload_destination(
    llm_name: &str,
    provider: &str,
    store: &UiPreferenceStore,
) -> String {
    if let Some(region) = selected_region(store, provider) {
        if option(provider, &region).is_some() {
            return format!("{llm_name}@{region}");
        }
    }
    llm_name.to_owned()
}

pub(crate) fn drop_lease_endpoint(
    provider: &str,
    store: &UiPreferenceStore,
) -> (Option<String>, Option<String>) {
    let Some(region) = selected_region(store, provider) else {
        return (None, None);
    };
    let Some(opt) = option(provider, &region) else {
        return (None, None);
    };
    if let Some(geo) = opt.inference_geo {
        return (None, Some(geo.to_owned()));
    }
    (
        Some(format!("{}{}", opt.base_url, opt.chat_completions_path)),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LlmConfig, ToolLoopConfig};
    use crate::model_registry::{ModelEntry, ModelRegistry};

    fn test_config(provider: &str, model: &str, url: &str, api_key_env: Option<&str>) -> LlmConfig {
        LlmConfig {
            provider: provider.into(),
            model: model.into(),
            url: url.into(),
            inference_geo: None,
            api_key_env: api_key_env.map(str::to_owned),
            api_key: Some("test-key".into()),
            web_search: false,
            thinking_level: None,
            chaining: false,
            context_window: None,
            file_upload: None,
            native: None,
            tool_loop: ToolLoopConfig {
                max_iterations: 10,
                max_identical_calls: 3,
                max_stale_reads: 3,
                max_no_progress_writes: 3,
                max_request_chars: 0,
            },
        }
    }

    #[test]
    fn ut_pap_1241_endpoint_preference_allowlist_and_store() {
        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1241
        // COUNTEREXAMPLE: an arbitrary URL, explicit "global", or single-endpoint
        // provider (gemini/deepseek/ollama-cloud) is accepted into ui-preferences.json.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        assert!(selected_map(&store).is_empty());
        assert_eq!(selected_option(&store, "openai").unwrap().id, "global");
        assert!(selected_option(&store, "gemini").is_none());
        assert!(selected_option(&store, "deepseek").is_none());
        assert!(selected_option(&store, "ollama-cloud").is_none());

        store
            .set(
                PREFERENCE_KEY,
                Some(r#"{"openai":"eu","xai":"eu","anthropic":"us","moonshot":"cn"}"#.into()),
            )
            .unwrap();
        let map = selected_map(&store);
        assert_eq!(map.get("openai").map(String::as_str), Some("eu"));
        assert_eq!(map.get("xai").map(String::as_str), Some("eu"));
        assert_eq!(map.get("anthropic").map(String::as_str), Some("us"));
        assert_eq!(map.get("moonshot").map(String::as_str), Some("cn"));

        let file = dir.path().join("ui-preferences.json");
        let before = std::fs::read(&file).unwrap();
        for invalid in [
            r#"[]"#,
            r#""eu""#,
            r#"{"openai":"global"}"#,
            r#"{"openai":"https://evil.example"}"#,
            r#"{"openai":"mars"}"#,
            r#"{"gemini":"eu"}"#,
            r#"{"deepseek":"cn"}"#,
            r#"{"ollama-cloud":"us"}"#,
            r#"{"ollama":"us"}"#,
            r#"{"unknown":"us"}"#,
            r#"{"openai":123}"#,
            r#"{not json"#,
        ] {
            assert!(
                store.set(PREFERENCE_KEY, Some(invalid.into())).is_err(),
                "{invalid}"
            );
            assert_eq!(std::fs::read(&file).unwrap(), before, "{invalid}");
        }

        store.set(PREFERENCE_KEY, None).unwrap();
        assert!(selected_map(&store).is_empty());
        assert_eq!(selected_option(&store, "openai").unwrap().id, "global");
    }

    #[test]
    fn ut_pap_1241_apply_to_config_and_disclosures() {
        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1241
        // COUNTEREXAMPLE: official URL is not rewritten to regional URL, custom
        // loopback URL is overwritten, or upload consent matches across regions.
        let mut openai = test_config(
            "openai",
            "openai-auto-router",
            "https://api.openai.com",
            None,
        );
        apply_to_config(&mut openai, Some("eu"));
        assert_eq!(openai.url, "https://eu.api.openai.com");
        assert_eq!(openai.inference_geo, None);

        let mut xai = test_config("xai", "grok-4", "https://api.x.ai", None);
        apply_to_config(&mut xai, Some("eu"));
        assert_eq!(xai.url, "https://eu-west-1.api.x.ai");

        let mut moonshot = test_config("moonshot", "kimi-k3", "https://api.moonshot.ai", None);
        apply_to_config(&mut moonshot, Some("cn"));
        assert_eq!(moonshot.url, "https://api.moonshot.cn");

        let mut anthropic = test_config(
            "anthropic",
            "anthropic-auto-router",
            "https://api.anthropic.com",
            None,
        );
        apply_to_config(&mut anthropic, Some("us"));
        assert_eq!(anthropic.url, "https://api.anthropic.com");
        assert_eq!(anthropic.inference_geo.as_deref(), Some("us"));
        apply_to_config(&mut anthropic, None);
        assert_eq!(anthropic.inference_geo, None);

        let mut custom = test_config(
            "openai",
            "openai-auto-router",
            "http://127.0.0.1:9000",
            None,
        );
        apply_to_config(&mut custom, Some("eu"));
        assert_eq!(custom.url, "http://127.0.0.1:9000");

        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        assert_eq!(origin_display("openai", "OpenAI", &store), "OpenAI");
        assert_eq!(
            upload_destination("openai/auto", "openai", &store),
            "openai/auto"
        );

        store
            .set(
                PREFERENCE_KEY,
                Some(r#"{"openai":"eu","anthropic":"us"}"#.into()),
            )
            .unwrap();
        assert_eq!(
            origin_display("openai", "OpenAI", &store),
            "OpenAI · Europe"
        );
        assert_eq!(
            upload_destination("openai/auto", "openai", &store),
            "openai/auto@eu"
        );
        assert_eq!(
            upload_destination("anthropic/auto", "anthropic", &store),
            "anthropic/auto@us"
        );
        assert_eq!(
            drop_lease_endpoint("openai", &store),
            (
                Some("https://eu.api.openai.com/v1/chat/completions".into()),
                None
            )
        );
        assert_eq!(
            drop_lease_endpoint("anthropic", &store),
            (None, Some("us".into()))
        );
    }

    #[tokio::test]
    async fn ut_pap_1241_registry_endpoint_switch_rebuilds_and_invalidates() {
        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1241
        // COUNTEREXAMPLE: switching endpoint fails to rebuild standard client,
        // overwrites non-standard-account row, or falls back to Global on error.
        let standard = test_config(
            "openai",
            "openai-auto-router",
            "https://api.openai.com",
            Some("PAPYRUS_OPENAI_API_KEY"),
        );
        let custom = test_config(
            "openai",
            "gpt-5.6-sol",
            "http://127.0.0.1:9999",
            Some("PAPYRUS_CUSTOM_OPENAI_KEY"),
        );
        let entry = |id: &str, cfg: &LlmConfig| ModelEntry {
            id: id.into(),
            label: id.into(),
            client: crate::llm::client_from_config(cfg).ok(),
            unavailable_reason: None,
            tool_loop: cfg.tool_loop,
            file_upload: None,
            provider: cfg.provider.clone(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("openai/auto", &standard),
                entry("openai/custom", &custom),
            ],
            vec![standard.clone(), custom.clone()],
        );

        let before_std = registry.effective_config(&standard);
        assert_eq!(before_std.url, "https://api.openai.com");

        let mut next = BTreeMap::new();
        next.insert("openai".into(), "eu".into());
        let changed = registry.set_provider_endpoints(next).unwrap();
        assert_eq!(changed, vec!["openai"]);

        let after_std = registry.effective_config(&standard);
        assert_eq!(after_std.url, "https://eu.api.openai.com");
        let after_custom = registry.effective_config(&custom);
        assert_eq!(after_custom.url, "http://127.0.0.1:9999");

        // No silent fallback when switching to regional endpoint with missing standard key:
        // standard row becomes unavailable with missing-key message rather than keeping old client.
        let snap = registry.snapshot();
        if crate::secrets::get("PAPYRUS_OPENAI_API_KEY").is_none() {
            assert!(snap[0].client.is_none());
            assert!(snap[0]
                .unavailable_reason
                .as_deref()
                .is_some_and(|r| r.contains("PAPYRUS_OPENAI_API_KEY")));
        }
    }
}
