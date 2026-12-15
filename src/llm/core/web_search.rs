//! REQ-PAP-025 / DET-PAP-021 (issue #1361): the providers with their own web
//! search, and the author's per-provider Search the web switch. Whether a
//! provider can search is its fact, not configuration; whether it may is the
//! switch, held with the other interface preferences.
use std::collections::BTreeSet;

use crate::ui_preferences::UiPreferenceStore;

/// The providers whose own web search Papyrus uses.
pub const PROVIDERS: [&str; 4] = ["openai", "anthropic", "gemini", "xai"];

/// The interface preference naming the providers switched off.
pub const PREFERENCE_KEY: &str = "papyrus-web-search-off";

pub fn supported(provider: &str) -> bool {
    PROVIDERS.contains(&provider)
}

/// The switched-off providers: absent means none; anything but a JSON array
/// of distinct supported provider ids is refused.
pub fn parse(value: Option<&str>) -> Result<BTreeSet<String>, String> {
    let Some(text) = value else {
        return Ok(BTreeSet::new());
    };
    let ids: Vec<String> = serde_json::from_str(text)
        .map_err(|_| format!("{PREFERENCE_KEY} must be a list of provider names"))?;
    let mut off = BTreeSet::new();
    for id in ids {
        if !supported(&id) {
            return Err(format!("{PREFERENCE_KEY} names an unknown provider: {id}"));
        }
        if !off.insert(id.clone()) {
            return Err(format!("{PREFERENCE_KEY} names {id} twice"));
        }
    }
    Ok(off)
}

/// Whether this provider's models may search the web now. Preferences that
/// cannot be read count as switched off: nothing goes to a search unasked.
pub(crate) fn enabled(store: &UiPreferenceStore, provider: &str) -> bool {
    supported(provider)
        && store
            .all()
            .ok()
            .and_then(|values| parse(values.get(PREFERENCE_KEY).map(String::as_str)).ok())
            .is_some_and(|off| !off.contains(provider))
}

/// REQ-PAP-272 / DET-PAP-262: Papyrus's own website tools are for providers
/// without their own search, and only once the native host is registered.
pub fn website_tools_allowed(provider: &str, host_registered: bool) -> bool {
    host_registered && !supported(provider)
}

/// Test-only endpoint that records every JSON request body and refuses it,
/// so a client's real wire request can be inspected without a provider.
#[cfg(test)]
pub(crate) async fn recording_endpoint() -> (
    String,
    std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
) {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
        let record = record.clone();
        async move {
            if let Ok(value) = serde_json::from_slice(&body) {
                record.lock().unwrap().push(value);
            }
            (
                axum::http::StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({"error": {"message": "recorded"}})),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}"), seen)
}

/// Test-only: whether any recorded request declared a tool matching `search`.
#[cfg(test)]
pub(crate) fn declares(
    bodies: &std::sync::Mutex<Vec<serde_json::Value>>,
    search: impl Fn(&serde_json::Value) -> bool,
) -> bool {
    bodies.lock().unwrap().iter().any(|body| {
        body["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(&search))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_863_web_search_preference() {
        // CONFORMANCE: REQ-PAP-025 / UT-PAP-863
        // COUNTEREXAMPLE: an unknown or duplicated provider id is stored,
        // absence reads as off, or an unreadable store lets search through.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        for provider in PROVIDERS {
            assert!(enabled(&store, provider), "{provider} defaults on");
        }
        for provider in [
            "moonshot",
            "deepseek",
            "ollama-cloud",
            "ollama",
            "mistralrs",
            "prism",
        ] {
            assert!(
                !supported(provider) && !enabled(&store, provider),
                "{provider}"
            );
        }

        store
            .set(PREFERENCE_KEY, Some(r#"["gemini","xai"]"#.into()))
            .unwrap();
        assert!(!enabled(&store, "gemini"));
        assert!(!enabled(&store, "xai"));
        assert!(enabled(&store, "openai"));
        assert!(enabled(&store, "anthropic"));

        let file = dir.path().join("ui-preferences.json");
        let before = std::fs::read(&file).unwrap();
        for refused in [
            r#""xai""#,
            "{}",
            "[1]",
            r#"["moonshot"]"#,
            r#"["xai","xai"]"#,
            "[not json",
        ] {
            assert!(
                store.set(PREFERENCE_KEY, Some(refused.into())).is_err(),
                "{refused}"
            );
            assert_eq!(
                std::fs::read(&file).unwrap(),
                before,
                "{refused} changed the file"
            );
        }
        assert!(!enabled(&store, "xai"));

        store.set(PREFERENCE_KEY, None).unwrap();
        for provider in PROVIDERS {
            assert!(enabled(&store, provider), "{provider} on again");
        }

        let corrupt = tempfile::tempdir().unwrap();
        std::fs::write(corrupt.path().join("ui-preferences.json"), b"{not json").unwrap();
        let broken = UiPreferenceStore::open(corrupt.path());
        for provider in PROVIDERS {
            assert!(!enabled(&broken, provider), "{provider} fails off");
        }
    }

    fn config(provider: &str, model: &str, url: String) -> crate::config::LlmConfig {
        crate::config::LlmConfig {
            provider: provider.into(),
            model: model.into(),
            url,
            inference_geo: None,
            api_key_env: None,
            api_key: Some("key".into()),
            web_search: false,
            thinking_level: None,
            chaining: false,
            context_window: None,
            file_upload: None,
            native: None,
            tool_loop: crate::config::ToolLoopConfig {
                max_iterations: 4,
                max_identical_calls: 2,
                max_stale_reads: 2,
                max_no_progress_writes: 2,
                max_request_chars: 0,
            },
        }
    }

    #[tokio::test]
    async fn ut_pap_864_configured_clients_search_and_switch_removes_it() {
        // CONFORMANCE: REQ-PAP-025 / UT-PAP-864
        // COUNTEREXAMPLE: the shipped `web_search: false` keeps Grok or Gemini
        // from searching, or the switched-off copy still sends the search tool.
        use crate::llm::{ToolMessage, ToolSpec};
        let tool = ToolSpec {
            name: "read_document".into(),
            description: "Read the document".into(),
            parameters: serde_json::json!({"type": "object", "properties": {}}),
        };
        type Probe = fn(&serde_json::Value) -> bool;
        let cases: [(&str, &str, Probe); 2] = [
            ("xai", "grok-4.7", |t| t["type"] == "web_search"),
            ("gemini", "gemini-4.8-flash", |t| {
                t["type"] == "google_search"
            }),
        ];
        for (provider, model, search) in cases {
            let (url, on) = recording_endpoint().await;
            let client = crate::llm::client_from_config(&config(provider, model, url)).unwrap();
            let _ = client
                .chat_tools(
                    vec![ToolMessage::User("hi".into())],
                    std::slice::from_ref(&tool),
                )
                .await;
            assert!(
                declares(&on, search),
                "{provider} searches despite web_search: false"
            );

            let (url, off) = recording_endpoint().await;
            let client = crate::llm::client_from_config(&config(provider, model, url)).unwrap();
            let without = client.without_web_search().expect("a copy without search");
            let _ = without
                .chat_tools(
                    vec![ToolMessage::User("hi".into())],
                    std::slice::from_ref(&tool),
                )
                .await;
            assert!(
                !off.lock().unwrap().is_empty(),
                "{provider} sent its request"
            );
            assert!(
                !declares(&off, search),
                "{provider} copy declares no search"
            );
            assert!(
                declares(&off, |t| t["name"] == "read_document"
                    || t["function"]["name"] == "read_document"),
                "{provider} keeps Papyrus's tools"
            );
        }
        for (provider, model) in [("moonshot", "kimi-k3"), ("deepseek", "deepseek-v4-flash")] {
            let client = crate::llm::client_from_config(&config(
                provider,
                model,
                "http://127.0.0.1:9".into(),
            ))
            .unwrap();
            assert!(
                client.without_web_search().is_none(),
                "{provider} has no search"
            );
        }
    }

    #[test]
    fn ut_pap_865_website_tools_withheld_from_provider_search() {
        // CONFORMANCE: REQ-PAP-272 / UT-PAP-865
        // COUNTEREXAMPLE: a Grok turn with PNG input and a registered host is
        // offered open_website, or Moonshot loses it.
        for provider in PROVIDERS {
            assert!(!website_tools_allowed(provider, true), "{provider}");
        }
        for provider in [
            "moonshot",
            "deepseek",
            "ollama-cloud",
            "ollama",
            "mistralrs",
            "prism",
        ] {
            assert!(website_tools_allowed(provider, true), "{provider}");
            assert!(
                !website_tools_allowed(provider, false),
                "{provider} without host"
            );
        }
        let png = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        let offered = |provider: &str| {
            crate::authoring::helper_tool_specs_with_capabilities(
                Some(&png),
                false,
                website_tools_allowed(provider, true),
            )
            .into_iter()
            .filter(|spec| matches!(spec.name.as_str(), "open_website" | "inspect_website"))
            .count()
        };
        assert_eq!(offered("gemini"), 0);
        assert_eq!(offered("xai"), 0);
        assert_eq!(offered("moonshot"), 2);
    }
}
