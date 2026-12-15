//! REQ-PAP-353 / DET-PAP-346: bounded, authoritative cloud model discovery.
use super::{ModelEntry, ModelRegistry};
use futures::{stream, StreamExt};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct CloudCatalogue {
    names: Option<BTreeSet<String>>,
    entries: Vec<ModelEntry>,
    configured: Vec<(usize, ModelEntry)>,
    attempted: Option<Instant>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Tags {
    models: Vec<Tag>,
}
#[derive(Deserialize)]
struct Tag {
    name: String,
}

fn names_from_tags(body: &[u8]) -> Result<BTreeSet<String>, String> {
    let tags: Tags = serde_json::from_slice(body).map_err(|_| {
        "Ollama Cloud returned an invalid model catalogue. Retry the catalogue refresh.".to_string()
    })?;
    let mut names = BTreeSet::new();
    for tag in tags.models {
        if tag.name.is_empty()
            || tag
                .name
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(
                "Ollama Cloud returned an invalid model name. Retry the catalogue refresh.".into(),
            );
        }
        names.insert(tag.name);
    }
    Ok(names)
}

// REQ-PAP-353 / DET-PAP-346: text is delivered through scoped tools;
// only official vision metadata authorizes binary image observations.
fn file_capability(show: &serde_json::Value) -> crate::config::FileUploadCapability {
    let mut mime_types = vec!["text/plain".to_owned()];
    let vision = show
        .get("capabilities")
        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
        .is_some_and(|caps| caps.iter().any(|cap| cap == "vision"));
    if vision {
        mime_types.extend(["image/png", "image/jpeg", "image/webp"].map(str::to_owned));
        #[cfg(target_os = "macos")]
        mime_types.push("application/pdf".into());
    }
    crate::config::FileUploadCapability { mime_types }
}

fn cloud_name(config: &crate::config::LlmConfig, names: &BTreeSet<String>) -> Option<String> {
    // Old shipped direct-cloud entries used the CLI :cloud alias. Only use its
    // canonical counterpart when that exact name occurs in the official tags.
    if names.contains(&config.model) {
        return Some(config.model.clone());
    }
    config
        .model
        .strip_suffix(":cloud")
        .filter(|name| names.contains(*name))
        .map(str::to_owned)
}

// REQ-PAP-353 / DET-PAP-346: names are path data, never navigation authority.
fn model_card_url(name: &str) -> Option<String> {
    let mut segments: Vec<_> = name.split('/').collect();
    if segments.len() > 2
        || segments
            .iter()
            .any(|segment| segment.is_empty() || matches!(*segment, "." | ".."))
    {
        return None;
    }
    if segments.len() == 1 {
        segments.insert(0, "library");
    }
    let mut url = reqwest::Url::parse("https://ollama.com/").ok()?;
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(segments);
    Some(url.into())
}

impl ModelRegistry {
    pub(crate) fn ollama_cloud_configured(&self) -> bool {
        let has_client = self
            .entries
            .read()
            .expect("model registry lock")
            .iter()
            .any(|entry| entry.provider == "ollama-cloud" && entry.client.is_some());
        if has_client {
            return true;
        }
        self.configs
            .iter()
            .flatten()
            .filter(|c| c.provider == "ollama-cloud")
            .any(|c| {
                c.api_key.is_some()
                    || c.api_key_env
                        .as_deref()
                        .and_then(crate::secrets::get)
                        .is_some()
            })
    }

    pub(crate) fn cloud_model_card(&self, model: &ModelEntry) -> Option<String> {
        if model.provider != "ollama-cloud" {
            return None;
        }
        if let Some(name) = model.id.strip_prefix("ollama-cloud/") {
            return model_card_url(name);
        }
        let entries = self.entries.read().expect("model registry lock");
        let index = entries.iter().position(|entry| entry.id == model.id)?;
        let config = self.configs.get(index)?.as_ref()?;
        model_card_url(config.model.strip_suffix(":cloud").unwrap_or(&config.model))
    }

    pub(crate) fn cloud_error(&self) -> Option<String> {
        self.cloud
            .read()
            .expect("cloud catalogue lock")
            .error
            .clone()
    }

    pub(crate) async fn refresh_ollama_cloud(&self, force: bool) {
        let Some(template) = self
            .configs
            .iter()
            .flatten()
            .find(|c| c.provider == "ollama-cloud")
        else {
            return;
        };
        let _refresh = self.cloud_refresh.lock().await;
        if !force
            && self
                .cloud
                .read()
                .expect("cloud catalogue lock")
                .attempted
                .is_some_and(|at| at.elapsed() < Duration::from_secs(300))
        {
            return;
        }
        let outcome = async {
            let client = crate::http_client::builder()
                .timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| {
                    "Ollama Cloud catalogue could not be requested. Retry the catalogue refresh."
                        .to_string()
                })?;
            let response = client
                .get(format!("{}/api/tags", template.url.trim_end_matches('/')))
                .send()
                .await
                .map_err(|_| {
                    "Ollama Cloud catalogue is unreachable. Check your connection and retry."
                        .to_string()
                })?;
            if !response.status().is_success() {
                return Err(format!(
                    "Ollama Cloud catalogue request failed ({}). Retry the catalogue refresh.",
                    response.status().as_u16()
                ));
            }
            let bytes = response.bytes().await.map_err(|_| {
                "Ollama Cloud catalogue could not be read. Retry the catalogue refresh.".to_string()
            })?;
            let names = names_from_tags(&bytes)?;
            let key = template
                .api_key_env
                .as_deref()
                .and_then(crate::secrets::get);
            let capabilities: BTreeMap<_, _> = stream::iter(names.iter().cloned().map(|name| {
                let client = &client;
                let key = &key;
                async move {
                    let mut request = client
                        .post(format!("{}/api/show", template.url.trim_end_matches('/')))
                        .json(&serde_json::json!({"model":name}));
                    if let Some(key) = key {
                        request = request.bearer_auth(key);
                    }
                    let show = match request.send().await {
                        Ok(response) if response.status().is_success() => response
                            .json::<serde_json::Value>()
                            .await
                            .unwrap_or_default(),
                        _ => serde_json::Value::Null,
                    };
                    (name, file_capability(&show))
                }
            }))
            .buffer_unordered(8)
            .collect()
            .await;
            Ok((names, capabilities))
        }
        .await;
        // Credential mutation and publication serialize; no await under this lock.
        let _mutation = self.mutation.lock().expect("provider mutation lock");
        let mut cloud = self.cloud.write().expect("cloud catalogue lock");
        cloud.attempted = Some(Instant::now());
        match outcome {
            Ok((names, capabilities)) => {
                let configured: BTreeSet<String> = self
                    .configs
                    .iter()
                    .flatten()
                    .filter(|c| c.provider == "ollama-cloud")
                    .filter_map(|c| cloud_name(c, &names))
                    .collect();
                cloud.entries = names
                    .difference(&configured)
                    .map(|name| {
                        let mut config = template.clone();
                        config.model = name.clone();
                        config.file_upload = capabilities.get(name).cloned();
                        config.context_window = None;
                        config.web_search = false;
                        config.thinking_level = None;
                        let (client, unavailable_reason) = cloud_client(&mut config);
                        ModelEntry {
                            id: format!("ollama-cloud/{name}"),
                            label: name.clone(),
                            client,
                            unavailable_reason,
                            tool_loop: config.tool_loop,
                            file_upload: config.file_upload.clone(),
                            provider: "ollama-cloud".into(),
                            web_search: false,
                            blurb: None,
                        }
                    })
                    .collect();
                let prior_capabilities: BTreeMap<_, _> = cloud
                    .configured
                    .iter()
                    .map(|(index, entry)| (*index, entry.file_upload.clone()))
                    .collect();
                cloud.configured = self.entries.read().expect("model registry lock").iter().enumerate()
                    .filter(|(_, entry)| entry.provider == "ollama-cloud").map(|(index, entry)| {
                        let mut projected = entry.clone();
                        if let Some(capability) = prior_capabilities.get(&index) { projected.file_upload = capability.clone(); }
                        let config = self.configs[index].as_ref().expect("configured cloud entry");
                        if let Some(name) = cloud_name(config, &names) {
                            let mut canonical = config.clone(); canonical.file_upload = capabilities.get(&name).cloned(); canonical.model = name;
                            projected.file_upload = canonical.file_upload.clone();
                            (projected.client, projected.unavailable_reason) = cloud_client(&mut canonical);
                        } else {
                            projected.client = None;
                            projected.unavailable_reason = Some("This model is no longer listed by Ollama Cloud. Choose another model or refresh the catalogue.".into());
                        }
                        (index, projected)
                    }).collect();
                cloud.names = Some(names);
                cloud.error = None;
            }
            Err(error) => cloud.error = Some(error),
        }
    }

    pub(super) fn project_cloud(&self, entries: &mut Vec<ModelEntry>) {
        let cloud = self.cloud.read().expect("cloud catalogue lock");
        for (index, entry) in entries
            .iter_mut()
            .enumerate()
            .filter(|(_, e)| e.provider == "ollama-cloud")
        {
            if let Some(error) = &cloud.error {
                if let Some((_, projected)) = cloud
                    .configured
                    .iter()
                    .find(|(position, _)| *position == index)
                {
                    entry.file_upload = projected.file_upload.clone();
                }
                entry.client = None;
                entry.unavailable_reason = Some(error.clone());
            } else if let Some((_, projected)) = cloud
                .configured
                .iter()
                .find(|(position, _)| *position == index)
            {
                *entry = projected.clone();
            } else if self.configs.get(index).and_then(Option::as_ref).is_some() {
                entry.client = None;
                entry.unavailable_reason = Some(
                    "Ollama Cloud catalogue has not loaded. Refresh models in Settings.".into(),
                );
            }
        }
        entries.extend(cloud.entries.iter().cloned().map(|mut entry| {
            if let Some(error) = &cloud.error {
                entry.client = None;
                entry.unavailable_reason = Some(error.clone());
            }
            entry
        }));
    }
}

fn cloud_client(
    config: &mut crate::config::LlmConfig,
) -> (
    Option<std::sync::Arc<dyn crate::llm::LlmClient>>,
    Option<String>,
) {
    config.api_key = config.api_key_env.as_deref().and_then(crate::secrets::get);
    if config.api_key.is_none() {
        return (
            None,
            Some(format!(
                "API key missing: {}",
                config
                    .api_key_env
                    .as_deref()
                    .unwrap_or("PAPYRUS_OLLAMA_API_KEY")
            )),
        );
    }
    match crate::llm::client_from_config(config) {
        Ok(client) => (Some(client), None),
        Err(error) => (None, Some(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // CONFORMANCE: REQ-PAP-353 / UT-PAP-650
    // COUNTEREXAMPLE: discovery drops namespaced/tagged or zero-size names, invents a default, accepts malformed members, or duplicates choices.
    // CONFORMANCE: REQ-PAP-353 / UT-PAP-650
    // COUNTEREXAMPLE: malformed capability metadata grants image delivery or vision models lose supported input types.
    #[test]
    fn ut_pap_650_cloud_file_capabilities() {
        for value in [
            serde_json::Value::Null,
            serde_json::json!({"capabilities":[]}),
            serde_json::json!({"capabilities":["completion","tools"]}),
            serde_json::json!({"capabilities":["vision",42]}),
            serde_json::json!({"capabilities":"vision"}),
        ] {
            assert_eq!(file_capability(&value).mime_types, vec!["text/plain"]);
        }
        let mut expected = vec!["text/plain", "image/png", "image/jpeg", "image/webp"];
        #[cfg(target_os = "macos")]
        expected.push("application/pdf");
        assert_eq!(
            file_capability(&serde_json::json!({"capabilities":["completion","vision","tools"]}))
                .mime_types,
            expected
        );
    }
    #[test]
    fn ut_pap_650_exact_cloud_names() {
        assert_eq!(
            names_from_tags(
                br#"{"models":[{"name":"org/new:tag","size":0},{"name":"new"},{"name":"new"}]}"#
            )
            .unwrap(),
            BTreeSet::from(["new".into(), "org/new:tag".into()])
        );
        assert!(names_from_tags(br#"{"models":[]}"#).unwrap().is_empty());
        for invalid in [
            br#"{}"#.as_slice(),
            br#"{"models":[{}]}"#,
            br#"{"models":[{"name":""}]}"#,
            br#"{"models":[{"name":"bad name"}]}"#,
            br#"{"models":null}"#,
            br#"{"models":[{"name":42}]}"#,
        ] {
            assert!(names_from_tags(invalid).is_err());
        }
    }
}

#[cfg(test)]
pub(super) mod integration_tests {
    use super::*;
    use crate::config::{LlmConfig, ToolLoopConfig};
    use std::sync::{Arc, Mutex};
    /// Serializes every catalogue test that changes the secret-reader
    /// environment, across the cloud and hosted catalogue suites.
    pub(in crate::model_registry) static ENV: tokio::sync::Mutex<()> =
        tokio::sync::Mutex::const_new(());
    fn config(url: String, model: &str) -> LlmConfig {
        LlmConfig {
            provider: "ollama-cloud".into(),
            model: model.into(),
            url,
            inference_geo: None,
            api_key_env: Some("PAPYRUS_TEST_957_CLOUD_KEY".into()),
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
        }
    }
    fn entry(id: &str, config: &LlmConfig) -> ModelEntry {
        ModelEntry {
            id: id.into(),
            label: config.model.clone(),
            client: None,
            unavailable_reason: Some("missing key".into()),
            tool_loop: config.tool_loop,
            file_upload: None,
            provider: config.provider.clone(),
            web_search: false,
            blurb: None,
        }
    }
    // CONFORMANCE: REQ-PAP-353 / UT-PAP-650
    // COUNTEREXAMPLE: a display label becomes a URL, legacy aliases select nonexistent cards, or a model name redirects navigation outside the fixed library origin.
    #[test]
    fn ut_pap_650_cloud_model_cards() {
        let configured = config("https://ollama.com".into(), "kimi-k2.7-code:cloud");
        let mut original = entry("m0", &configured);
        original.label = "Friendly label is not a model name".into();
        let registry = ModelRegistry::configured(vec![original.clone()], vec![configured.clone()]);
        assert_eq!(
            registry.cloud_model_card(&original).as_deref(),
            Some("https://ollama.com/library/kimi-k2.7-code")
        );
        for (name, expected) in [
            ("gemma4:31b", "https://ollama.com/library/gemma4:31b"),
            ("org/new:tag", "https://ollama.com/org/new:tag"),
            ("exact:cloud", "https://ollama.com/library/exact:cloud"),
            ("a?b#c%", "https://ollama.com/library/a%3Fb%23c%25"),
            (
                "https://evil.test",
                "https://ollama.com/library/https:/evil.test",
            ),
        ] {
            let dynamic = entry(&format!("ollama-cloud/{name}"), &configured);
            if name == "https://evil.test" {
                assert!(registry.cloud_model_card(&dynamic).is_none());
            } else {
                assert_eq!(
                    registry.cloud_model_card(&dynamic).as_deref(),
                    Some(expected)
                );
            }
        }
        for name in [
            "",
            ".",
            "..",
            "org/../other",
            "org/./other",
            "org//other",
            "/other",
            "other/",
            "org/other/extra",
        ] {
            assert!(model_card_url(name).is_none(), "unsafe path {name}");
        }
        let mut unrelated = original.clone();
        unrelated.provider = "openai".into();
        assert!(registry.cloud_model_card(&unrelated).is_none());
        unrelated.provider = "ollama-cloud".into();
        unrelated.id = "missing".into();
        assert!(registry.cloud_model_card(&unrelated).is_none());
        assert!(ModelRegistry::fixed(vec![original.clone()])
            .cloud_model_card(&original)
            .is_none());
        let tagged = config("https://ollama.com".into(), "gpt-oss:120b");
        let row = entry("m0", &tagged);
        assert_eq!(
            ModelRegistry::configured(vec![row.clone()], vec![tagged])
                .cloud_model_card(&row)
                .as_deref(),
            Some("https://ollama.com/library/gpt-oss:120b")
        );
    }
    // CONFORMANCE: REQ-PAP-353 / IT-PAP-267
    // COUNTEREXAMPLE: metadata refresh sends unbounded parallel requests, uses a different model name, or drops a discovered model.
    #[tokio::test]
    async fn it_pap_267_cloud_capability_concurrency() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let names = Arc::new(Mutex::new(Vec::new()));
        let (a, m, n) = (active.clone(), maximum.clone(), names.clone());
        let router=axum::Router::new().route("/api/tags",axum::routing::get(||async {axum::Json(serde_json::json!({"models":(0..17).map(|i|serde_json::json!({"name":format!("model-{i}")})).collect::<Vec<_>>()}))}))
            .route("/api/show",axum::routing::post(move |axum::Json(request):axum::Json<serde_json::Value>|{let(a,m,n)=(a.clone(),m.clone(),n.clone());async move {
                let count=a.fetch_add(1,Ordering::SeqCst)+1;m.fetch_max(count,Ordering::SeqCst);n.lock().unwrap().push(request["model"].as_str().unwrap().to_owned());tokio::time::sleep(Duration::from_millis(50)).await;a.fetch_sub(1,Ordering::SeqCst);axum::Json(serde_json::json!({"capabilities":["completion","vision"]}))
            }}));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut template = config(url, "model-0");
        template.api_key_env = None;
        let registry = ModelRegistry::configured(vec![entry("static", &template)], vec![template]);
        registry.refresh_ollama_cloud(true).await;
        assert_eq!(maximum.load(Ordering::SeqCst), 8);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(registry.snapshot().len(), 17);
        let mut actual = names.lock().unwrap().clone();
        actual.sort();
        let mut expected = (0..17).map(|i| format!("model-{i}")).collect::<Vec<_>>();
        expected.sort();
        assert_eq!(actual, expected);
        for row in registry.snapshot() {
            assert_eq!(
                row.file_upload.unwrap(),
                file_capability(&serde_json::json!({"capabilities":["vision"]}))
            );
        }
        server.abort();
    }
    // CONFORMANCE: REQ-PAP-353 / IT-PAP-267
    // COUNTEREXAMPLE: new cloud models route to an old model, stale discovery remains ready after failure, or removed credentials remain usable.
    #[tokio::test]
    async fn it_pap_267_cloud_transport_refresh_and_selection() {
        let _env = ENV.lock().await;
        std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
        std::env::remove_var("PAPYRUS_TEST_957_CLOUD_KEY");
        let body = Arc::new(Mutex::new(
            serde_json::json!({"models":[{"name":"old"},{"name":"org/new:tag","size":0},{"name":"org/new:tag"}]}),
        ));
        let reply = body.clone();
        let show_reply = body.clone();
        let show_calls = Arc::new(Mutex::new(Vec::new()));
        let recorded_show = show_calls.clone();
        let router = axum::Router::new().route(
            "/api/tags",
            axum::routing::get(move || {
                let reply = reply.clone();
                async move {
                    let value = reply.lock().unwrap().clone();
                    if value["delay"] == true {
                        tokio::time::sleep(Duration::from_secs(7)).await;
                    }
                    let status = if value["failed"] == true {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        axum::http::StatusCode::OK
                    };
                    (status, axum::Json(value))
                }
            }),
        );
        let router = router.route(
            "/api/show",
            axum::routing::post(
                move |headers: axum::http::HeaderMap,
                      axum::Json(request): axum::Json<serde_json::Value>| {
                    let state = show_reply.clone();
                    let calls = recorded_show.clone();
                    async move {
                        calls.lock().unwrap().push((
                            request["model"].as_str().unwrap().to_owned(),
                            headers
                                .get("authorization")
                                .map(|v| v.to_str().unwrap().to_owned()),
                        ));
                        let state = state.lock().unwrap().clone();
                        if state["show_slow"] == true {
                            tokio::time::sleep(Duration::from_secs(7)).await;
                        }
                        let status = if state["show_failed"] == true {
                            axum::http::StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            axum::http::StatusCode::OK
                        };
                        (
                            status,
                            axum::Json(if state["show_bad"] == true {
                                serde_json::json!({"capabilities":["vision",42]})
                            } else if request["model"] == "org/new:tag" {
                                serde_json::json!({"capabilities":["completion","vision","tools"]})
                            } else {
                                serde_json::json!({"capabilities":["completion","tools"]})
                            }),
                        )
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let cloud_config = config(url, "old:cloud");
        let mut local = entry("local", &cloud_config);
        local.provider = "ollama".into();
        local.client = Some(Arc::new(crate::llm::ScriptedClient::from_text("local")));
        local.unavailable_reason = None;
        let mut local_config = cloud_config.clone();
        local_config.provider = "ollama".into();
        let registry = ModelRegistry::configured(
            vec![local, entry("static", &cloud_config)],
            vec![local_config, cloud_config],
        );
        registry.refresh_ollama_cloud(true).await;
        assert!(registry.cloud_error().is_none());
        let models = registry.snapshot();
        assert_eq!(models.len(), 3);
        let new = registry.select(Some("ollama-cloud/org/new:tag"));
        assert_eq!(new.id, "ollama-cloud/org/new:tag");
        assert_eq!(new.label, "org/new:tag");
        assert_eq!(new.provider, "ollama-cloud");
        assert!(new.client.is_none());
        assert_eq!(
            new.unavailable_reason.as_deref(),
            Some("API key missing: PAPYRUS_TEST_957_CLOUD_KEY")
        );
        assert_eq!(new.tool_loop, config(String::new(), "").tool_loop);
        assert_eq!(
            new.file_upload.unwrap(),
            file_capability(&serde_json::json!({"capabilities":["vision"]}))
        );
        assert_eq!(
            registry
                .select(Some("static"))
                .file_upload
                .unwrap()
                .mime_types,
            vec!["text/plain"]
        );
        let mut calls = show_calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(
            calls,
            vec![("old".into(), None), ("org/new:tag".into(), None)]
        );
        assert!(!new.web_search);
        assert!(new.blurb.is_none());
        assert!(registry.select(Some("unknown")).client.is_none());
        assert_eq!(registry.select(Some("unknown")).id, "unknown");
        std::env::set_var("PAPYRUS_TEST_957_CLOUD_KEY", "synthetic-test-key");
        registry.refresh_ollama_cloud(true).await;
        assert_eq!(
            registry
                .select(Some("ollama-cloud/org/new:tag"))
                .client
                .unwrap()
                .name(),
            "ollama-cloud/org/new:tag"
        );
        assert!(registry.select(Some("static")).client.is_some());
        let calls = show_calls.lock().unwrap().clone();
        assert!(calls.contains(&(
            "org/new:tag".into(),
            Some("Bearer synthetic-test-key".into())
        )));
        body.lock().unwrap()["show_bad"] = serde_json::json!(true);
        registry.refresh_ollama_cloud(true).await;
        assert!(registry.cloud_error().is_none());
        assert!(registry
            .select(Some("ollama-cloud/org/new:tag"))
            .client
            .is_some());
        assert_eq!(
            registry
                .select(Some("ollama-cloud/org/new:tag"))
                .file_upload
                .unwrap()
                .mime_types,
            vec!["text/plain"]
        );

        for flag in ["show_failed", "show_slow"] {
            body.lock().unwrap()["show_bad"] = serde_json::json!(false);
            body.lock().unwrap()[flag] = serde_json::json!(true);
            let start = Instant::now();
            registry.refresh_ollama_cloud(true).await;
            if flag == "show_slow" {
                assert!(
                    start.elapsed() >= Duration::from_secs(4)
                        && start.elapsed() < Duration::from_secs(7)
                );
            }
            assert!(registry.cloud_error().is_none());
            assert!(registry
                .select(Some("ollama-cloud/org/new:tag"))
                .client
                .is_some());
            assert_eq!(
                registry
                    .select(Some("ollama-cloud/org/new:tag"))
                    .file_upload
                    .unwrap()
                    .mime_types,
                vec!["text/plain"]
            );
            body.lock().unwrap()[flag] = serde_json::json!(false);
        }
        *body.lock().unwrap() = serde_json::json!({"wrong":[]});
        registry.cloud.write().unwrap().attempted = Some(Instant::now() - Duration::from_secs(299));
        registry.refresh_ollama_cloud(false).await; // cache protects already published choices
        assert!(registry.cloud_error().is_none());
        registry.cloud.write().unwrap().attempted = Some(Instant::now() - Duration::from_secs(300));
        registry.refresh_ollama_cloud(false).await;
        assert!(registry.cloud_error().unwrap().contains("invalid"));
        assert!(registry
            .select(Some("ollama-cloud/org/new:tag"))
            .client
            .is_none());
        assert!(registry.select(Some("static")).client.is_none());
        assert!(registry.select(Some("local")).client.is_some());
        *body.lock().unwrap() = serde_json::json!({"models":[]});
        registry.refresh_ollama_cloud(false).await;
        assert!(registry.cloud_error().unwrap().contains("invalid"));
        registry.refresh_ollama_cloud(true).await;
        assert!(registry.cloud_error().is_none());
        assert_eq!(registry.snapshot().len(), 2);
        assert!(registry
            .select(Some("static"))
            .unavailable_reason
            .unwrap()
            .contains("no longer"));
        assert!(registry
            .select(Some("ollama-cloud/org/new:tag"))
            .client
            .is_none());
        *body.lock().unwrap() = serde_json::json!({"models":[{"name":"new"}]});
        registry.refresh_ollama_cloud(true).await;
        assert!(registry.select(Some("ollama-cloud/new")).client.is_some());
        std::env::remove_var("PAPYRUS_TEST_957_CLOUD_KEY");
        registry
            .refresh_provider_with_key("ollama-cloud", None)
            .unwrap();
        assert!(registry.select(Some("ollama-cloud/new")).client.is_none());
        registry.refresh_ollama_cloud(true).await;
        assert!(registry.select(Some("ollama-cloud/new")).client.is_none());
        *body.lock().unwrap() = serde_json::json!({"failed":true});
        registry.refresh_ollama_cloud(true).await;
        assert!(registry.cloud_error().unwrap().contains("503"));
        *body.lock().unwrap() = serde_json::json!({"delay":true,"models":[]});
        let start = Instant::now();
        registry.refresh_ollama_cloud(true).await;
        assert!(
            start.elapsed() >= Duration::from_secs(4) && start.elapsed() < Duration::from_secs(7)
        );
        assert!(registry.cloud_error().unwrap().contains("unreachable"));
        assert!(registry.select(Some("local")).client.is_some());
        server.abort();
        std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER");
    }
}
