use super::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// Issue #1654: since #1619 every OpenAI and Anthropic tool step streams. A
/// fixture answers a streamed request with the same response as events.
fn openai_answer(response: Value, streamed: bool) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !streamed {
        return axum::Json(response).into_response();
    }
    let completed = json!({"type": "response.completed", "response": response});
    axum::response::Response::builder()
        .header("content-type", "text/event-stream")
        .body(axum::body::Body::from(format!(
            "data: {completed}\n\ndata: [DONE]\n\n"
        )))
        .unwrap()
}

fn anthropic_answer(text: &str, streamed: bool) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !streamed {
        return axum::Json(json!({"type":"message","role":"assistant","content":[{"type":"text","text":text}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":3}})).into_response();
    }
    let events = [
        json!({"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":text}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ]
    .map(|event| format!("data: {event}\n\n"))
    .join("");
    axum::response::Response::builder()
        .header("content-type", "text/event-stream")
        .body(axum::body::Body::from(events))
        .unwrap()
}

fn identity(provider: &str, id: &str) -> String {
    match (provider, id) {
        ("gemini", "original") => "gemini-6.0-flash-lite",
        ("gemini", "future") => "gemini-6.0-flash",
        ("xai", "original") => "grok-6.0",
        ("xai", "future") => "grok-build-6.0",
        ("anthropic", "original") => "claude-sonnet-6-0",
        ("anthropic", "future") => "claude-haiku-6-0",
        ("openai", "original") => "gpt-6.0-sol",
        ("openai", "future") => "gpt-6.0-luna",
        ("moonshot", "original") => "kimi-k6",
        ("moonshot", "future") => "kimi-k6-pro",
        ("deepseek", "original") => "deepseek-v6-pro",
        ("deepseek", "future") => "deepseek-v6-flash",
        _ => id,
    }
    .to_owned()
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: authenticated Argon or a qualifying future Pro is discarded by a permanent Pro ban.
#[test]
fn ut_pap_651_gemini_argon_and_pro_regression() {
    let (models, _) = page(
        "gemini",
        &catalogue("gemini", &["gemini-4-argon", "gemini-4.5-pro-preview"]),
    )
    .unwrap();
    let expected: BTreeMap<_, _> = models
        .into_iter()
        .map(|model| (model.id.clone(), model))
        .collect();
    assert_eq!(latest::select("gemini", expected.clone()), expected);
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: an old family survives the floor, 3.10 sorts as a decimal,
// an alias supplies an unstated version, or an accepted row loses its metadata.
#[test]
fn ut_pap_651_gemini_floor_literal_versions_and_metadata() {
    for family in ["flash-lite", "flash", "pro", "argon"] {
        for (version, eligible) in [
            ("2.9", false),
            ("3", false),
            ("3.1", false),
            ("3.4", false),
            ("3.5", false),
            ("3.10", false),
            ("4.1", true),
            ("4", true),
            ("12.1", true),
            ("3.5.1", false),
            ("3.x", false),
            ("99999999999999999999999999999999", false),
            ("3.99999999999999999999999999999999", false),
        ] {
            for suffix in ["", "-preview", "-preview-2026-10-14"] {
                let id = format!("gemini-{version}-{family}{suffix}");
                let (rows, cursor) = page("gemini", &catalogue("gemini", &[&id])).unwrap();
                assert_eq!(cursor, None);
                let original = rows[0].clone();
                assert_eq!(original.id, id);
                assert_eq!(original.label, format!("Label {id}"));
                assert_eq!(original.context, Some(12345));
                assert_eq!(original.created, None);
                let source = BTreeMap::from([(id.clone(), original)]);
                let expected = if eligible {
                    source.clone()
                } else {
                    BTreeMap::new()
                };
                assert_eq!(latest::select("gemini", source), expected, "{id}");
            }
        }
        for id in [
            format!("gemini-{family}-latest"),
            format!("gemini-4-{family}-latest"),
            format!("gemini-4-{family}-image"),
            format!("gemini-4-{family}-tts"),
            format!("gemini-4-{family}-live"),
            format!("gemini-4-{family}-preview-customtools"),
        ] {
            let (rows, _) = page("gemini", &catalogue("gemini", &[&id])).unwrap();
            let source = rows.into_iter().map(|row| (row.id.clone(), row)).collect();
            assert!(latest::select("gemini", source).is_empty(), "{id}");
        }
        let stable = format!("gemini-4.10-{family}");
        let preview = format!("{stable}-preview-2026-10-14");
        let earlier = format!("gemini-4.5-{family}");
        let (rows, _) = page(
            "gemini",
            &catalogue("gemini", &[&earlier, &preview, &stable]),
        )
        .unwrap();
        let source: BTreeMap<_, _> = rows.into_iter().map(|row| (row.id.clone(), row)).collect();
        assert_eq!(
            latest::select("gemini", source.clone()),
            BTreeMap::from([(stable.clone(), source[&stable].clone())])
        );
    }
    let ids = [
        "gemini-3.1-pro-preview",
        "gemini-3.4-flash",
        "gemini-3-flash-lite",
        "gemini-2.5-argon",
    ];
    let (rows, _) = page("gemini", &catalogue("gemini", &ids)).unwrap();
    assert!(latest::select(
        "gemini",
        rows.into_iter().map(|row| (row.id.clone(), row)).collect()
    )
    .is_empty());
    // Provider-local policy: numerically older accepted families of the other
    // hosted adapters retain their own existing selectors.
    for (provider, id) in [
        ("anthropic", "claude-sonnet-3-1"),
        ("openai", "gpt-3.1-sol"),
        ("xai", "grok-3.1"),
    ] {
        let (rows, _) = page(provider, &catalogue(provider, &[id])).unwrap();
        let source: BTreeMap<_, _> = rows.into_iter().map(|row| (row.id.clone(), row)).collect();
        assert_eq!(
            latest::select(provider, source.clone()),
            source,
            "{provider}"
        );
    }
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: configured old Pro or a failed-refresh physical cache remains
// offered/executable, selection silently falls back, or configuration is edited.
#[tokio::test]
async fn ut_pap_651_gemini_floor_configured_and_cached_admission() {
    let mut old = config("gemini", "http://127.0.0.1:1".into());
    old.model = "gemini-3.1-pro-preview".into();
    old.api_key = Some("synthetic".into());
    let mut future = old.clone();
    future.model = "gemini-4-argon".into();
    let entry = |id: &str, config: &LlmConfig| ModelEntry {
        id: id.into(),
        label: format!("Saved {id}"),
        provider: "gemini".into(),
        client: Some(Arc::new(crate::llm::ScriptedClient::from_text(
            "must not substitute",
        ))),
        unavailable_reason: None,
        tool_loop: config.tool_loop,
        file_upload: config.file_upload.clone(),
        web_search: config.web_search,
        blurb: Some("Owner-declared description".into()),
    };
    let originals = [entry("old-choice", &old), entry("current-choice", &future)];
    let registry = ModelRegistry::configured(originals.to_vec(), vec![old.clone(), future.clone()]);
    let configurations_before = registry.configs.clone();
    // Before any catalogue is loaded, an explicit old direct selection has no
    // executable client; the absence of discovery cannot permit old dispatch.
    let selected = registry.select(Some("old-choice"));
    assert_eq!(selected.id, "old-choice");
    assert!(selected.client.is_none());
    assert_eq!(registry.hosted_offered(&selected), Some(false));
    for failed_refresh in [false, true] {
        {
            let mut states = registry.hosted.write().unwrap();
            let state = states.get_mut("gemini").unwrap();
            state.names = Some(BTreeSet::from([
                old.model.clone(),
                future.model.clone(),
                "gemini-3.4-flash".into(),
                "gemini-4.10-flash".into(),
            ]));
            state.entries = ["gemini-3.4-flash", "gemini-4.10-flash"]
                .into_iter()
                .map(|model| {
                    let mut physical = entry(&format!("gemini/{model}"), &future);
                    physical.label = format!("Published {model}");
                    physical.file_upload = None;
                    physical.web_search = false;
                    physical.blurb = None;
                    physical
                })
                .collect();
            state.error = failed_refresh.then(|| "503 catalogue fixture failed".into());
        }
        let rows = registry.snapshot();
        let selected = registry.select(Some("old-choice"));
        assert_eq!(selected.id, "old-choice");
        assert_eq!(selected.label, originals[0].label);
        assert_eq!(selected.provider, originals[0].provider);
        assert_eq!(selected.tool_loop, originals[0].tool_loop);
        assert_eq!(selected.file_upload, originals[0].file_upload);
        assert_eq!(selected.web_search, originals[0].web_search);
        assert_eq!(selected.blurb, originals[0].blurb);
        assert!(selected.client.is_none());
        assert!(!registry.hosted_automatic(&selected));
        assert_eq!(registry.hosted_offered(&selected), Some(false));
        assert!(
            selected
                .unavailable_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("Gemini 4")),
            "{:?}",
            selected.unavailable_reason
        );
        let cached_old = rows.iter().find(|row| row.id == "gemini/gemini-3.4-flash");
        if let Some(row) = cached_old {
            assert!(row.client.is_none());
            assert_eq!(registry.hosted_offered(row), Some(false));
        }
        let denied = registry.select(Some("gemini/gemini-3.4-flash"));
        assert_eq!(denied.id, "gemini/gemini-3.4-flash");
        assert!(denied.client.is_none());
        let current = rows
            .iter()
            .find(|row| row.id == "gemini/gemini-4.10-flash")
            .unwrap();
        assert_eq!(current.label, "Published gemini-4.10-flash");
        assert_eq!(current.provider, "gemini");
        assert_eq!(current.file_upload, None);
        assert!(!current.web_search);
        assert_eq!(current.blurb, None);
        assert_eq!(current.tool_loop, future.tool_loop);
        assert!(!registry.hosted_automatic(current));
        assert_eq!(registry.hosted_offered(current), Some(true));
        assert_eq!(current.client.is_some(), !failed_refresh);
        assert_eq!(
            current.unavailable_reason,
            failed_refresh.then(|| "503 catalogue fixture failed".into())
        );
        let configured = rows.iter().find(|row| row.id == "current-choice").unwrap();
        assert_eq!(configured.id, originals[1].id);
        assert_eq!(configured.label, originals[1].label);
        assert_eq!(configured.provider, originals[1].provider);
        assert_eq!(configured.tool_loop, originals[1].tool_loop);
        assert_eq!(configured.file_upload, originals[1].file_upload);
        assert_eq!(configured.web_search, originals[1].web_search);
        assert_eq!(configured.blurb, originals[1].blurb);
        assert_eq!(configured.client.is_some(), !failed_refresh);
        assert_eq!(registry.hosted_offered(configured), Some(true));
        assert_eq!(registry.configs, configurations_before);
    }
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: a numeric minor sorts lexically, aliases duplicate families, specialist names survive or a missing family is fabricated.
#[test]
fn ut_pap_651_gemini_latest_family_matrix() {
    let raw = [
        "gemini-3-argon",
        "gemini-4-argon-preview-2026-10-01",
        "gemini-4-argon",
        "gemini-3.1-pro-preview",
        "gemini-3.1-pro",
        "gemini-4.5-pro-preview",
        "gemini-4.5-pro",
        "gemini-4.9-flash",
        "gemini-4.10-flash-preview",
        "gemini-4.10-flash",
        "gemini-3.5-flash-lite",
        "gemini-4-flash-lite-preview",
        "gemini-4-flash-lite",
        "gemini-4-argon-image",
        "gemini-4-pro-tts",
        "gemini-4-flash-image",
        "gemini-4-flash-lite-live",
        "gemini-4-unknown",
        "gemini-flash-latest",
    ];
    let (models, _) = page("gemini", &catalogue("gemini", &raw)).unwrap();
    let source: BTreeMap<_, _> = models
        .into_iter()
        .map(|model| (model.id.clone(), model))
        .collect();
    let expected: BTreeMap<_, _> = [
        "gemini-4-argon",
        "gemini-4.5-pro",
        "gemini-4.10-flash",
        "gemini-4-flash-lite",
        // Issue #1509: a published family the list never named.
        "gemini-4-unknown",
    ]
    .into_iter()
    .map(|id| (id.into(), source[id].clone()))
    .collect();
    assert_eq!(latest::select("gemini", source.clone()), expected);
    for (family, expected) in [
        ("argon", "gemini-4-argon"),
        ("pro", "gemini-4.5-pro"),
        ("flash", "gemini-4.10-flash"),
        ("flash-lite", "gemini-4-flash-lite"),
    ] {
        let only = source
            .iter()
            .filter(|(id, _)| {
                id.contains(&format!("-{family}"))
                    && latest::select(
                        "gemini",
                        BTreeMap::from([((*id).clone(), source[*id].clone())]),
                    )
                    .contains_key(*id)
            })
            .map(|(id, model)| (id.clone(), model.clone()))
            .collect();
        let selected = latest::select("gemini", only);
        assert!(selected.contains_key(expected));
    }
    assert!(latest::select("gemini", BTreeMap::new()).is_empty());
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: physical Gemini choices stay offered with Auto, legacy direct discovery disappears, or the concrete client becomes virtual/ineligible for summaries.
#[tokio::test]
async fn ut_pap_651_gemini_auto_offering_and_concrete_clients() {
    for automatic in [false, true] {
        let mut seed = config("gemini", "http://127.0.0.1:1".into());
        seed.model = if automatic {
            "gemini-auto-router"
        } else {
            "gemini-catalogue"
        }
        .into();
        seed.api_key = Some("synthetic".into());
        seed.thinking_level = None;
        seed.context_window = None;
        seed.file_upload = None;
        seed.web_search = false;
        let client = automatic.then(|| crate::llm::client_from_config(&seed).unwrap());
        if let Some(client) = &client {
            client.set_current_model_catalogue(&BTreeSet::from(["gemini-4-argon".into()]));
        }
        let registry = ModelRegistry::configured(
            vec![ModelEntry {
                id: "seed".into(),
                label: "Google Gemini".into(),
                provider: "gemini".into(),
                client,
                unavailable_reason: None,
                tool_loop: seed.tool_loop,
                file_upload: None,
                web_search: false,
                blurb: None,
            }],
            vec![seed.clone()],
        );
        let mut physical = seed.clone();
        physical.model = "gemini-4-argon".into();
        physical.context_window = Some(12345);
        let row = ModelEntry {
            id: "gemini/gemini-4-argon".into(),
            label: "Gemini 4 Argon".into(),
            provider: "gemini".into(),
            client: Some(crate::llm::client_from_config(&physical).unwrap()),
            unavailable_reason: None,
            tool_loop: physical.tool_loop,
            file_upload: None,
            web_search: false,
            blurb: None,
        };
        {
            let mut states = registry.hosted.write().unwrap();
            let state = states.get_mut("gemini").unwrap();
            state.names = Some(BTreeSet::from(["gemini-4-argon".into()]));
            state.entries = vec![row];
        }
        let snapshot = registry.snapshot();
        let seed_row = snapshot.iter().find(|row| row.id == "seed").unwrap();
        let row = snapshot
            .iter()
            .find(|row| row.id == "gemini/gemini-4-argon")
            .unwrap();
        assert_eq!(registry.hosted_automatic(seed_row), automatic);
        assert_eq!(registry.hosted_offered(seed_row), Some(automatic));
        assert_eq!(seed_row.client.is_some(), automatic);
        assert!(!registry.hosted_automatic(row));
        assert_eq!(registry.hosted_offered(row), Some(!automatic));
        assert!(row.client.is_some());
        assert_eq!(row.client.as_ref().unwrap().name(), "gemini/gemini-4-argon");
        assert!(row
            .client
            .as_ref()
            .unwrap()
            .routed_capabilities()
            .await
            .unwrap()
            .is_none());
        assert_eq!(row.client.as_ref().unwrap().context_window(), Some(12345));
        assert_eq!(row.id, "gemini/gemini-4-argon");
        assert_eq!(row.label, "Gemini 4 Argon");
        assert_eq!(row.provider, "gemini");
        assert_eq!(row.unavailable_reason, None);
        assert_eq!(row.tool_loop, physical.tool_loop);
        assert_eq!(row.file_upload, None);
        assert!(!row.web_search);
        assert_eq!(row.blurb, None);
    }
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: every discovered identity is offered, 5.9 wins over 5.10,
// dated duplicates or specialist endpoints survive, or an old GPT major is offered.
#[test]
fn ut_pap_651_latest_authoring_families() {
    let cases: Vec<(&str, Vec<&str>, Vec<&str>)> = vec![
        (
            "anthropic",
            vec![
                "claude-haiku-4-5-20251001",
                "claude-haiku-5-5",
                "claude-sonnet-5-9",
                "claude-sonnet-5-10",
                "claude-sonnet-5-10-20261001",
                "claude-opus-5-5",
                "claude-fable-5",
                "claude-fable-5-1",
                "claude-unknown-6",
            ],
            vec![
                "claude-haiku-5-5",
                "claude-sonnet-5-10",
                "claude-opus-5-5",
                "claude-fable-5-1",
                // Issue #1509: a published family the list never named.
                "claude-unknown-6",
            ],
        ),
        (
            "gemini",
            vec![
                "gemini-2.5-flash",
                "gemini-4.8-flash",
                "gemini-4.8-flash-preview",
                "gemini-4.5-flash-lite",
                "gemini-3.1-pro-preview",
                "gemini-4.5-pro-preview",
                "gemini-4.8-flash-tts",
                "gemini-4.8-flash-image",
                "gemini-flash-latest",
                "gemini-4.5-transcribe",
                "gemma-4-31b",
                "lyria-3.5",
                "gemini-3.1-pro-preview-customtools",
            ],
            vec![
                "gemini-4.8-flash",
                "gemini-4.5-flash-lite",
                "gemini-4.5-pro-preview",
            ],
        ),
        (
            "openai",
            vec![
                "gpt-5.6-terra",
                "gpt-6-sol",
                "gpt-6.1-sol",
                "gpt-6.1-sol-2026-10-01",
                "gpt-6-luna",
                "gpt-6-astra",
                "gpt-6.2",
                "gpt-6.2-pro",
                "gpt-6-mini",
                "gpt-6-nano",
                "gpt-image-2.5-flare",
                "gpt-audio",
                "gpt-6-search-api",
                "gpt-6-codex",
                "text-embedding-3-small",
                "omni-moderation-latest",
                "o4-mini",
                "chat-latest",
                "gpt-9999999999999999999999999999999",
            ],
            vec![
                "gpt-6.1-sol",
                "gpt-5.6-terra",
                "gpt-6-luna",
                "gpt-6-astra",
                "gpt-6.2",
                "gpt-6.2-pro",
                "gpt-6-mini",
                "gpt-6-nano",
                // Issue #1509: a published single-word tier is its own family.
                "gpt-6-codex",
            ],
        ),
        (
            "xai",
            vec![
                "grok-4.20-0309",
                "grok-4.7",
                "grok-build-0.1",
                "grok-code-fast-2",
                "grok-imagine-image",
                "grok-4.20-multi-agent-0309",
                "grok-4.20-reasoning-latest",
            ],
            vec!["grok-4.7", "grok-code-fast-2"],
        ),
    ];
    for (provider, ids, expected) in cases {
        let (models, _) = page(provider, &catalogue(provider, &ids)).unwrap();
        let mut raw: BTreeMap<_, _> = models.into_iter().map(|m| (m.id.clone(), m)).collect();
        if provider == "xai" {
            for (id, created) in [
                ("grok-4.20-0309", 100),
                ("grok-4.7", 200),
                ("grok-build-0.1", 100),
                ("grok-code-fast-2", 200),
            ] {
                raw.get_mut(id).unwrap().created = Some(created);
            }
        }
        let expected: BTreeMap<_, _> = expected
            .into_iter()
            .map(|id| (id.to_owned(), raw[id].clone()))
            .collect();
        assert_eq!(
            latest::select(provider, raw.clone()),
            expected,
            "{provider}"
        );
        assert_eq!(latest::select(provider, BTreeMap::new()), BTreeMap::new());
        if provider == "xai" {
            raw.values_mut().for_each(|m| m.created = None);
            assert!(latest::select(provider, raw).is_empty());
        }
    }
}
fn catalogue(provider: &str, ids: &[&str]) -> Value {
    let ids = ids
        .iter()
        .map(|id| identity(provider, id))
        .collect::<Vec<_>>();
    let items: Vec<_> = ids.iter().map(|id| match provider {
        "gemini" => json!({"name":format!("models/{id}"),"displayName":format!("Label {id}"),"inputTokenLimit":12345,"supportedGenerationMethods":["generateContent"]}),
        "xai" => json!({"id":id,"input_modalities":["text","image"],"output_modalities":["text"],"max_prompt_length":23456,"created":123}),
        "anthropic" => json!({"id":id,"display_name":format!("Label {id}"),"created_at":"2026-10-08T00:00:00Z","type":"model","max_input_tokens":34567,"max_tokens":789,"capabilities":{"thinking":{"types":{"adaptive":{"supported":true}}},"effort":{"high":{"supported":true}}}}),
        "moonshot" => kimi(id, json!(["low","high","max"]), &["text","image"]),
        "deepseek" => deepseek(id, &format!("Label {id}"), &["text","image"], &["text"], json!(["low","high","max"])),
        _ => json!({"id":id,"object":"model","owned_by":"owner","created":123}),
    }).collect();
    match provider {
        "gemini" | "xai" => json!({"models":items}),
        "anthropic" => json!({"data":items,"has_more":false}),
        _ => json!({"data":items}),
    }
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: fields are dropped, unknown file/thinking capabilities are invented, non-authoring models are admitted, or malformed IDs/required metadata and cursors are accepted.
#[test]
fn ut_pap_651_hosted_page_contract() {
    for (provider, context) in [
        ("gemini", Some(12345)),
        ("xai", Some(23456)),
        ("anthropic", Some(34567)),
        ("openai", None),
    ] {
        let value = catalogue(provider, &["future-model"]);
        let (models, cursor) = page(provider, &value).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "future-model");
        assert_eq!(
            models[0].label,
            if matches!(provider, "gemini" | "anthropic") {
                "Label future-model"
            } else {
                "future-model"
            }
        );
        assert_eq!(models[0].context, context);
        assert_eq!(
            models[0].created,
            if matches!(provider, "xai" | "openai") {
                Some(123)
            } else {
                None
            }
        );
        assert_eq!(cursor, None);
        assert_eq!(
            page(provider, &catalogue(provider, &[])).unwrap(),
            (vec![], None)
        );
        assert!(page(provider, &json!({"wrong":[]})).is_err());
        for bad in ["", "two words", "\ncontrol", &"x".repeat(257)] {
            let mut value = value.clone();
            let array = if matches!(provider, "gemini" | "xai") {
                "models"
            } else {
                "data"
            };
            value[array][0][if provider == "gemini" { "name" } else { "id" }] = json!(bad);
            assert!(
                page(provider, &value).is_err(),
                "{provider} accepted {bad:?}"
            );
        }
    }
    for provider in ["gemini", "xai"] {
        let mut value = catalogue(provider, &["excluded"]);
        if provider == "gemini" {
            value["models"][0]["supportedGenerationMethods"] = json!(["embedContent"]);
        } else {
            value["models"][0]["output_modalities"] = json!(["image"]);
        }
        assert!(page(provider, &value).unwrap().0.is_empty());
        value["models"][0][if provider == "gemini" {
            "supportedGenerationMethods"
        } else {
            "input_modalities"
        }] = json!([42]);
        assert!(page(provider, &value).is_err());
    }
    for field in ["max_tokens", "max_input_tokens"] {
        for bad in [json!(0), json!(null), json!(-1), json!("10")] {
            let mut value = catalogue("anthropic", &["future"]);
            value["data"][0][field] = bad;
            assert!(page("anthropic", &value).is_err());
        }
    }
    for provider in ["gemini", "anthropic"] {
        let mut value = catalogue(provider, &["future"]);
        if provider == "gemini" {
            value["nextPageToken"] = json!("next");
        } else {
            value["has_more"] = json!(true);
            value["last_id"] = json!("next");
        }
        assert_eq!(page(provider, &value).unwrap().1.as_deref(), Some("next"));
        value[if provider == "gemini" {
            "nextPageToken"
        } else {
            "last_id"
        }] = json!(null);
        assert!(page(provider, &value).is_err());
    }
    assert!(page("openai", &catalogue("openai", &vec!["same"; 513])).is_err());
}

fn config(provider: &str, url: String) -> LlmConfig {
    LlmConfig {
        provider: provider.into(),
        model: identity(provider, "original"),
        url,
        inference_geo: None,
        api_key_env: Some("PAPYRUS_TEST_971_KEY".into()),
        api_key: None,
        web_search: true,
        context_window: Some(99999),
        thinking_level: Some("high".into()),
        chaining: false,
        file_upload: Some(crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        }),
        native: None,
        tool_loop: crate::config::ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 4,
            max_stale_reads: 8,
            max_no_progress_writes: 5,
            max_request_chars: 0,
        },
    }
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: a valid second page is lost, a cursor uses the wrong query field,
// 21 distinct pages or 513 distinct models are admitted, or a stalled request waits indefinitely.
#[tokio::test]
async fn it_pap_268_pagination_and_transport_bounds() {
    let mode = Arc::new(Mutex::new("valid"));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let (m, q) = (mode.clone(), requests.clone());
    let router = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let (m, q) = (m.clone(), q.clone());
        async move {
            q.lock().unwrap().push(uri.to_string());
            let mode = *m.lock().unwrap();
            let provider = uri.path().split('/').nth(1).unwrap().to_string();
            let n = uri
                .query()
                .and_then(|s| s.split('=').nth(1))
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            if mode == "timeout" {
                tokio::time::sleep(Duration::from_secs(6)).await;
            }
            if mode == "deadline" {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            let ids = if mode == "total" && n == 0 {
                (0..512).map(|i| format!("model-{i}")).collect::<Vec<_>>()
            } else {
                vec![if n == 0 {
                    identity(&provider, "original")
                } else {
                    identity(&provider, "future")
                }]
            };
            let mut value = catalogue(
                &provider,
                &ids.iter().map(String::as_str).collect::<Vec<_>>(),
            );
            if n == 0 || matches!(mode, "pages" | "deadline") {
                if provider == "gemini" {
                    value["nextPageToken"] = json!((n + 1).to_string());
                } else {
                    value["has_more"] = json!(true);
                    value["last_id"] = json!((n + 1).to_string());
                }
            }
            axum::Json(value)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for provider in ["gemini", "anthropic"] {
        let c = config(provider, format!("{base}/{provider}"));
        *mode.lock().unwrap() = "valid";
        requests.lock().unwrap().clear();
        let models = fetch(&c, "synthetic-971").await.unwrap().models;
        assert_eq!(models.keys().map(String::as_str).collect::<Vec<_>>(), {
            let mut expected = vec![identity(provider, "original"), identity(provider, "future")];
            expected.sort();
            expected
        });
        let q = requests.lock().unwrap().clone();
        assert_eq!(q.len(), 2);
        assert!(q[1].ends_with(if provider == "gemini" {
            "?pageToken=1"
        } else {
            "?after_id=1"
        }));
        *mode.lock().unwrap() = "pages";
        requests.lock().unwrap().clear();
        assert!(fetch(&c, "synthetic-971").await.is_err());
        assert_eq!(requests.lock().unwrap().len(), 20);
        *mode.lock().unwrap() = "total";
        assert!(fetch(&c, "synthetic-971").await.is_err());
    }
    *mode.lock().unwrap() = "timeout";
    let start = Instant::now();
    assert!(
        fetch(&config("gemini", format!("{base}/gemini")), "synthetic-971")
            .await
            .unwrap_err()
            .contains("unreachable")
    );
    assert!(start.elapsed() >= Duration::from_secs(4));
    assert!(start.elapsed() < Duration::from_secs(7));
    // COUNTEREXAMPLE: individually fast pages bypass the whole-refresh deadline
    // or replace the last complete choices with a partial catalogue.
    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let previous_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_971_KEY", "synthetic-971");
    let c = config("gemini", format!("{base}/gemini"));
    let entry = ModelEntry {
        id: "m0".into(),
        label: "Configured Gemini".into(),
        client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
        unavailable_reason: None,
        provider: "gemini".into(),
        web_search: false,
        file_upload: None,
        tool_loop: c.tool_loop,
        blurb: None,
    };
    let registry = ModelRegistry::configured(vec![entry], vec![c]);
    *mode.lock().unwrap() = "valid";
    registry.refresh_hosted("gemini", true).await;
    let before = registry.snapshot();
    assert_eq!(before.len(), 2);
    assert!(before[0].client.is_some());
    *mode.lock().unwrap() = "deadline";
    let start = Instant::now();
    registry.refresh_hosted("gemini", true).await;
    assert!(start.elapsed() >= Duration::from_secs(28));
    assert!(start.elapsed() < Duration::from_secs(33));
    assert!(registry
        .hosted_error("gemini")
        .unwrap()
        .contains("timed out"));
    let after = registry.snapshot();
    assert_eq!(after.len(), before.len());
    assert_eq!(after[0].id, before[0].id);
    assert_eq!(after[0].label, before[0].label);
    assert_eq!(after[0].provider, before[0].provider);
    assert!(after[0].client.is_none());
    assert!(after[0]
        .unavailable_reason
        .as_ref()
        .unwrap()
        .contains("timed out"));
    std::env::remove_var("PAPYRUS_TEST_971_KEY");
    match previous_guard {
        Some(value) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", value),
        None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
    };
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: a paginated refresh publishes partial data, caches forever, routes to a template model, leaks a key on redirect, revives stale credentials, or blocks another provider after a failure.
#[tokio::test]
async fn it_pap_268_hosted_refresh_lifecycle() {
    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let prior_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_971_KEY", "synthetic-971");
    let replies = Arc::new(Mutex::new(
        PROVIDERS
            .into_iter()
            .map(|p| {
                (
                    p.to_owned(),
                    catalogue(p, &["original", "future", "future"]),
                )
            })
            .collect::<BTreeMap<_, _>>(),
    ));
    let requests = Arc::new(Mutex::new(Vec::<(String, axum::http::HeaderMap)>::new()));
    let activity = Arc::new(Mutex::new(BTreeMap::<String, (usize, usize)>::new()));
    let (r, q, a) = (replies.clone(), requests.clone(), activity.clone());
    let router = axum::Router::new().fallback(
        move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
            let (r, q, a) = (r.clone(), q.clone(), a.clone());
            async move {
                let path = uri.path().to_owned();
                q.lock().unwrap().push((uri.to_string(), headers));
                let provider = path.split('/').nth(1).unwrap_or("");
                {
                    let mut activity = a.lock().unwrap();
                    for key in [provider, "all"] {
                        let pair = activity.entry(key.into()).or_default();
                        pair.0 += 1;
                        pair.1 = pair.1.max(pair.0);
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                {
                    let mut activity = a.lock().unwrap();
                    for key in [provider, "all"] {
                        activity.get_mut(key).unwrap().0 -= 1;
                    }
                }

                let value = r
                    .lock()
                    .unwrap()
                    .get(provider)
                    .cloned()
                    .unwrap_or(json!({}));
                if value["delay"] == true {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let status = if value["failed"] == true {
                    axum::http::StatusCode::UNAUTHORIZED
                } else if value["redirect"] == true {
                    axum::http::StatusCode::TEMPORARY_REDIRECT
                } else {
                    axum::http::StatusCode::OK
                };
                (status, [("location", "/leaked")], axum::Json(value))
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let configs: Vec<_> = PROVIDERS
        .iter()
        .map(|p| {
            let mut template = config(p, format!("{base}/{p}"));
            template.chaining = true;
            template
        })
        .collect();
    let entries = configs
        .iter()
        .enumerate()
        .map(|(i, c)| ModelEntry {
            id: format!("m{i}"),
            label: format!("Original {i}"),
            client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
            unavailable_reason: None,
            provider: c.provider.clone(),
            web_search: true,
            file_upload: c.file_upload.clone(),
            tool_loop: c.tool_loop,
            blurb: Some("configured blurb".into()),
        })
        .collect();
    let registry = ModelRegistry::configured(entries, configs.clone());
    registry.refresh_catalogues(false).await;
    assert_eq!(requests.lock().unwrap().len(), PROVIDERS.len());
    assert!(
        activity.lock().unwrap()["all"].1 >= 2,
        "independent providers overlap discovery"
    );
    for (i, provider) in PROVIDERS.iter().enumerate() {
        let snapshot = registry.snapshot();
        let original = snapshot.iter().find(|e| e.id == format!("m{i}")).unwrap();
        assert_eq!(original.label, format!("Original {i}"));
        assert!(original.client.is_some());
        assert_eq!(
            registry.hosted_offered(original),
            Some(!matches!(*provider, "anthropic" | "openai"))
        );
        assert!(!registry.hosted_automatic(original));
        assert!(original.web_search);
        assert_eq!(original.file_upload, configs[i].file_upload);
        assert_eq!(original.blurb.as_deref(), Some("configured blurb"));
        let entry = registry.select(Some(&format!(
            "{provider}/{}",
            identity(provider, "future")
        )));
        assert_eq!(
            entry.id,
            format!("{provider}/{}", identity(provider, "future"))
        );
        assert_eq!(entry.provider, *provider);
        assert_eq!(
            registry.hosted_offered(&entry),
            Some(!matches!(*provider, "anthropic" | "openai"))
        );
        assert!(!registry.hosted_automatic(&entry));
        assert_eq!(
            entry.label,
            if matches!(*provider, "gemini" | "anthropic" | "deepseek") {
                format!("Label {}", identity(provider, "future"))
            } else if *provider == "moonshot" {
                moonshot_label(&identity(provider, "future"))
            } else {
                identity(provider, "future")
            }
        );
        assert!(entry.client.is_some());
        assert_eq!(entry.unavailable_reason, None);
        // Issue #1195: a discovered row carries its provider's declaration.
        assert_eq!(entry.file_upload, configs[i].file_upload);
        assert!(!entry.web_search);
        assert_eq!(entry.blurb, None);
        assert_eq!(entry.tool_loop, configs[i].tool_loop);
        assert_eq!(
            entry.client.as_ref().unwrap().name(),
            format!("{provider}/{}", identity(provider, "future"))
        );
        assert!(entry
            .client
            .as_ref()
            .unwrap()
            .routed_capabilities()
            .await
            .unwrap()
            .is_none());
        // CONFORMANCE: REQ-PAP-354 / IT-PAP-268
        // COUNTEREXAMPLE: a new dynamic Gemini/xAI model inherits retained
        // server context from its configured predecessor without metadata proof.
        assert!(!entry.client.as_ref().unwrap().supports_chaining());
        let expected_path = match *provider {
            "gemini" => "/v1beta/models",
            "xai" => "/v1/language-models",
            "deepseek" => "/models",
            _ => "/v1/models",
        };
        let calls = requests.lock().unwrap();
        let (_, headers) = calls
            .iter()
            .find(|(p, _)| p == &format!("/{provider}{expected_path}"))
            .unwrap();
        if *provider == "gemini" {
            assert_eq!(headers["x-goog-api-key"], "synthetic-971");
            assert!(!headers.contains_key("authorization"));
        } else if *provider == "anthropic" {
            assert_eq!(headers["x-api-key"], "synthetic-971");
            assert_eq!(headers["anthropic-version"], "2023-06-01");
            assert!(!headers.contains_key("authorization"));
        } else {
            assert_eq!(headers["authorization"], "Bearer synthetic-971");
        }
    }
    registry.refresh_catalogues(false).await;
    assert_eq!(requests.lock().unwrap().len(), PROVIDERS.len());
    // COUNTEREXAMPLE: an expired snapshot never refreshes or two same-provider
    // force refreshes overlap, even though independent providers may overlap.
    registry
        .hosted
        .write()
        .unwrap()
        .get_mut("xai")
        .unwrap()
        .attempted = Some(Instant::now() - Duration::from_secs(301));
    registry.refresh_hosted("xai", false).await;
    assert_eq!(requests.lock().unwrap().len(), PROVIDERS.len() + 1);
    futures::join!(
        registry.refresh_hosted("xai", true),
        registry.refresh_hosted("xai", true)
    );
    assert_eq!(requests.lock().unwrap().len(), PROVIDERS.len() + 3);
    assert_eq!(activity.lock().unwrap()["xai"].1, 1);
    replies
        .lock()
        .unwrap()
        .insert("gemini".into(), json!({"failed":true}));
    registry.refresh_hosted("gemini", true).await;
    assert!(registry.hosted_error("gemini").unwrap().contains("401"));
    for id in ["m0", &format!("gemini/{}", identity("gemini", "future"))] {
        let e = registry.select(Some(id));
        assert!(e.client.is_none());
        assert!(e.unavailable_reason.unwrap().contains("401"));
    }
    assert!(registry
        .select(Some(&format!("xai/{}", identity("xai", "future"))))
        .client
        .is_some());
    replies
        .lock()
        .unwrap()
        .insert("gemini".into(), catalogue("gemini", &[]));
    registry.refresh_hosted("gemini", true).await;
    assert_eq!(registry.hosted_error("gemini"), None);
    assert!(!registry
        .snapshot()
        .iter()
        .any(|e| e.id == format!("gemini/{}", identity("gemini", "future"))));
    assert!(registry.select(Some("m0")).client.is_none());
    assert_eq!(
        registry.hosted_offered(&registry.select(Some("m0"))),
        Some(false)
    );
    replies
        .lock()
        .unwrap()
        .insert("openai".into(), json!({"redirect":true}));
    registry.refresh_hosted("openai", true).await;
    assert!(registry.hosted_error("openai").unwrap().contains("307"));
    assert!(!requests.lock().unwrap().iter().any(|(p, _)| p == "/leaked"));
    // Old-key completion must not publish after invalidation.
    let mut delayed = catalogue("xai", &["late"]);
    delayed["delay"] = json!(true);
    replies.lock().unwrap().insert("xai".into(), delayed);
    let refresh = registry.refresh_hosted("xai", true);
    let invalidate = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        registry.refresh_provider_with_key("xai", None).unwrap();
    };
    futures::join!(refresh, invalidate);
    assert!(!registry.snapshot().iter().any(|e| e.id == "xai/late"));
    assert!(registry.select(Some("m1")).client.is_none());
    // Repeated pagination cursors fail with no published partial catalogue.
    let mut repeated = catalogue("gemini", &["partial"]);
    repeated["nextPageToken"] = json!("again");
    replies.lock().unwrap().insert("gemini".into(), repeated);
    assert!(fetch(&configs[0], "synthetic-971").await.is_err());
    assert!(!registry.snapshot().iter().any(|e| e.id == "gemini/partial"));
    // Body bounds apply even without a Content-Length header.
    let oversized = json!({"data":[],"padding":"x".repeat(MAX_BYTES)});
    replies.lock().unwrap().insert("openai".into(), oversized);
    assert!(fetch(&configs[3], "synthetic-971").await.is_err());
    std::env::remove_var("PAPYRUS_TEST_971_KEY");
    registry.refresh_hosted("anthropic", true).await;
    assert!(registry
        .hosted_error("anthropic")
        .unwrap()
        .contains("key missing"));
    assert!(registry
        .select(Some(&format!(
            "anthropic/{}",
            identity("anthropic", "future")
        )))
        .client
        .is_none());
    match prior_guard {
        Some(v) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", v),
        None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
    };
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: a discovered fixed choice is routed to a policy model, inherits unsupported effort/search settings, or accepts an explicit route override.
#[tokio::test]
async fn it_pap_268_native_fixed_request_contract() {
    use crate::llm::{ToolMessage, TurnRouteRequest, TurnSelection};
    let bodies = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let captured = bodies.clone();
    let app=axum::Router::new().fallback(move |uri:axum::http::Uri,body:axum::body::Bytes| {
        let captured=captured.clone();async move {
            let path=uri.path();
            if path=="/anthropic/v1/models" {return axum::response::IntoResponse::into_response(axum::Json(catalogue("anthropic",&["new-claude"])));}
            let value:Value=serde_json::from_slice(&body).unwrap();let streamed=value["stream"]==true;captured.lock().unwrap().push((path.into(),value));
            if path=="/openai/v1/responses" {openai_answer(json!({"id":"resp_test","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done"}]}],"usage":{"input_tokens":5,"output_tokens":3,"total_tokens":8}}),streamed)}
                else {anthropic_answer("Done",streamed)}
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (provider, id) in [("openai", "new-openai"), ("anthropic", "new-claude")] {
        let mut c = config(provider, format!("{base}/{provider}"));
        c.api_key = Some("synthetic".into());
        c.model = id.into();
        c.web_search = false;
        c.thinking_level = None;
        c.file_upload = None;
        let client = crate::llm::client_from_config(&c).unwrap();
        let request = |mode: &str, effort: Option<&str>| TurnRouteRequest {
            instruction: "Edit".into(),
            selection: TurnSelection {
                mode: mode.into(),
                reasoning_effort: effort.map(str::to_owned),
            },
            insight: None,
            document_context: None,
            source_context: None,
            visible_history: vec![],
            scope: None,
            available_tools: vec![],
        };
        assert!(client.routed_capabilities().await.unwrap().is_none());
        for (mode, effort) in [("sol", None), ("automatic", Some("high"))] {
            assert!(client.resolve_turn(request(mode, effort)).await.is_err());
        }
        let resolved = client
            .resolve_turn(request("automatic", None))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resolved.route.provider, provider);
        assert_eq!(resolved.route.mode, "fixed");
        assert_eq!(resolved.route.selected_model, id);
        assert_eq!(resolved.route.reasoning_effort, "provider-default");
        assert_eq!(resolved.route.router_model, None);
        assert_eq!(resolved.route.fallback, None);
        assert!(!resolved.route.insight_used);
        assert_eq!(resolved.router_usage, None);
        assert!(!resolved.compaction_called);
        assert_eq!(resolved.compaction_usage, None);
        // OpenAI offers its own search to a turn outside the authoring phases
        // only with a report to deliver, so the turn carries one.
        let report = crate::llm::ToolSpec {
            name: "submit_report".into(),
            description: "report".into(),
            parameters: json!({"type": "object", "properties": {}}),
        };
        resolved
            .client
            .chat_tools(vec![ToolMessage::User("Edit".into())], &[report])
            .await
            .unwrap();
        let bodies = bodies.lock().unwrap();
        let (path, body) = bodies.last().unwrap();
        assert_eq!(body["model"], id);
        if provider == "openai" {
            assert_eq!(path, "/openai/v1/responses");
            assert!(body.get("reasoning").is_none());
            assert!(body.get("context_management").is_none());
            assert_eq!(body["store"], false);
        } else {
            assert_eq!(path, "/anthropic/v1/messages");
            assert_eq!(body["max_tokens"], 789);
            assert!(body.get("thinking").is_none());
            assert!(body.get("output_config").is_none());
        }
        // CONFORMANCE: REQ-PAP-025 / IT-PAP-268 (issue #1361)
        // COUNTEREXAMPLE: a discovered model's `web_search: false` row keeps
        // it from the provider's own search while the switch is on.
        assert!(body["tools"].as_array().is_some_and(|tools| tools
            .iter()
            .any(|t| t["type"].as_str().is_some_and(|t| t.contains("search")))));
    }
    // CONFORMANCE: REQ-PAP-354 / IT-PAP-268
    // COUNTEREXAMPLE: a preserved Auto identity dispatches an old classifier,
    // compactor or generation target after the latest catalogue retires its policy.
    for provider in ["openai", "anthropic"] {
        let mut c = config(provider, format!("{base}/{provider}"));
        c.model = format!("{provider}-auto-router");
        c.api_key = Some("synthetic".into());
        let client = crate::llm::client_from_config(&c).unwrap();
        client.set_current_model_catalogue(&BTreeSet::from(["latest-future-model".into()]));
        assert_eq!(client.auto_policy_is_current(), Some(false));
        assert_eq!(
            serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
            json!({"automatic":false,"models":[]})
        );
        let before = bodies.lock().unwrap().len();
        let result = client
            .resolve_turn(TurnRouteRequest {
                instruction: "Edit".into(),
                selection: TurnSelection {
                    mode: "automatic".into(),
                    reasoning_effort: None,
                },
                insight: Some("Current insight".into()),
                document_context: None,
                source_context: None,
                visible_history: vec![],
                scope: None,
                available_tools: vec![],
            })
            .await;
        assert!(
            matches!(result, Err(crate::llm::LlmError::Unavailable(ref error)) if error.contains("current eligible"))
        );
        assert_eq!(bodies.lock().unwrap().len(), before);
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: Auto executes pinned predecessor IDs, sends inherited effort
// to a new GPT family, changes models mid-turn, or reuses stale Claude metadata.
#[tokio::test]
async fn it_pap_268_latest_auto_native_wire_and_refresh() {
    use crate::llm::{ToolMessage, TurnRouteRequest, TurnSelection};
    let bodies = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let generation = Arc::new(std::sync::atomic::AtomicUsize::new(6));
    let captured = bodies.clone();
    let epoch = generation.clone();
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
        let captured=captured.clone(); let epoch=epoch.clone(); async move {
            let path=uri.path();
            let value: Value=if body.is_empty(){Value::Null}else{serde_json::from_slice(&body).unwrap()};
            captured.lock().unwrap().push((path.into(),value.clone()));
            if path=="/anthropic/v1/models" {
                let version=epoch.load(std::sync::atomic::Ordering::SeqCst);
                let data=["haiku","sonnet","opus","fable"].map(|family|json!({
                    "id":format!("claude-{family}-{version}-0"),"type":"model","display_name":format!("Current {family}"),
                    "created_at":"2026-10-08T00:00:00Z","max_input_tokens":100000,"max_tokens":1000,
                    "capabilities":{"thinking":{"types":{"adaptive":{"supported":true}}},"effort":{"low":{"supported":true},"high":{"supported":true}}}
                }));
                return axum::response::IntoResponse::into_response(axum::Json(json!({"data":data,"has_more":false})));
            }
            if path=="/openai/v1/responses" {
                let text=if value["text"]["format"]["name"]=="papyrus_route" {
                    let instruction=value["input"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
                    let complexity=if instruction.ends_with("routine"){"routine"}else if instruction.ends_with("exceptional"){"exceptional"}else{"standard"};
                    json!({"complexity":complexity,"operation":"answer","kind":"answer","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}).to_string()
                } else { "Done".into() };
                return openai_answer(json!({"id":"resp_latest","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}],"usage":{"input_tokens":5,"output_tokens":3,"total_tokens":8}}),value["stream"]==true);
            }
            let version=epoch.load(std::sync::atomic::Ordering::SeqCst);
            let text=if value.pointer("/output_config/format/schema/properties/selection").is_some() {json!({"selection":format!("claude-sonnet-{version}-0::high")}).to_string()} else {"Done".into()};
            anthropic_answer(&text,value["stream"]==true)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let request = |instruction: &str| TurnRouteRequest {
        instruction: instruction.into(),
        selection: TurnSelection {
            mode: "automatic".into(),
            reasoning_effort: None,
        },
        insight: Some("Disposable context".into()),
        document_context: None,
        source_context: None,
        visible_history: vec![],
        scope: None,
        available_tools: vec![],
    };
    let mut c = config("openai", format!("{base}/openai"));
    c.model = "openai-auto-router".into();
    c.api_key = Some("synthetic".into());
    c.web_search = false;
    let openai = crate::llm::client_from_config(&c).unwrap();
    openai.set_current_model_catalogue(&BTreeSet::from([
        "gpt-6-luna".into(),
        "gpt-6.2-terra".into(),
        "gpt-6.1-sol".into(),
        "gpt-6.3-astra".into(),
    ]));
    for (class, target) in [
        ("routine", "gpt-6-luna"),
        ("standard", "gpt-6.2-terra"),
        ("exceptional", "gpt-6.1-sol"),
    ] {
        let start = bodies.lock().unwrap().len();
        let resolved = openai.resolve_turn(request(class)).await.unwrap().unwrap();
        assert_eq!(resolved.route.provider, "openai");
        assert_eq!(resolved.route.mode, "automatic");
        assert_eq!(resolved.route.selected_model, target);
        assert_eq!(
            resolved.route.router_model.as_deref(),
            Some("gpt-6.2-terra")
        );
        assert_eq!(resolved.route.reasoning_effort, "provider-default");
        assert_eq!(resolved.route.fallback, None);
        assert_eq!(resolved.router_usage.as_ref().unwrap().consumed(), Some(8));
        assert!(!resolved.compaction_called);
        assert!(resolved.compaction_usage.is_none());
        let initial = vec![ToolMessage::User("Answer".into())];
        let first = resolved
            .client
            .chat_tools(initial.clone(), &[])
            .await
            .unwrap();
        let crate::llm::ToolChatResponse::Calls(calls) = first.response else {
            panic!("expected local task intent")
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "declare_task_intent");
        let mut acknowledged = initial;
        acknowledged.push(ToolMessage::AssistantToolCalls(calls.clone()));
        acknowledged.push(ToolMessage::ToolResult {
            call_id: calls[0].id.clone(),
            name: calls[0].name.clone(),
            content:
                "ok: task intent accepted\n\nAuthoritative current-document outline:\n(document is empty)"
                    .into(),
        });
        resolved.client.chat_tools(acknowledged, &[]).await.unwrap();
        let calls = bodies.lock().unwrap();
        assert_eq!(calls.len(), start + 2);
        assert_eq!(calls[start].1["model"], "gpt-6.2-terra");
        assert!(calls[start].1.get("reasoning").is_none());
        assert_eq!(calls[start + 1].1["model"], target);
        assert!(calls[start + 1].1.get("reasoning").is_none());
        // CONFORMANCE: REQ-PAP-247 / IT-PAP-268
        // COUNTEREXAMPLE: routed successor models running at provider-default strip
        // context_management compaction while fixed OpenAI requests omit it.
        assert_eq!(
            calls[start + 1].1["context_management"],
            json!([{"type":"compaction","compact_threshold":100000}])
        );
    }
    let astra_start = bodies.lock().unwrap().len();
    let mut astra_req = request("Answer");
    astra_req.selection = TurnSelection {
        mode: "astra".into(),
        reasoning_effort: None,
    };
    let astra_resolved = openai.resolve_turn(astra_req).await.unwrap().unwrap();
    assert_eq!(astra_resolved.route.selected_model, "gpt-6.3-astra");
    assert_eq!(astra_resolved.route.reasoning_effort, "provider-default");
    astra_resolved
        .client
        .chat_tools(vec![ToolMessage::User("Answer".into())], &[])
        .await
        .unwrap();
    {
        let calls = bodies.lock().unwrap();
        assert_eq!(calls.len(), astra_start + 1);
        assert_eq!(calls[astra_start].1["model"], "gpt-6.3-astra");
        assert!(calls[astra_start].1.get("reasoning").is_none());
        assert_eq!(
            calls[astra_start].1["context_management"],
            json!([{"type":"compaction","compact_threshold":100000}])
        );
    }
    c.provider = "anthropic".into();
    c.url = format!("{base}/anthropic");
    c.model = "anthropic-auto-router".into();
    let anthropic = crate::llm::client_from_config(&c).unwrap();
    let names = |version| {
        ["haiku", "sonnet", "opus", "fable"]
            .map(|family| format!("claude-{family}-{version}-0"))
            .into_iter()
            .collect::<BTreeSet<_>>()
    };
    anthropic.set_current_model_catalogue(&names(6));
    let caps = anthropic.routed_capabilities().await.unwrap().unwrap();
    assert!(caps.automatic);
    assert_eq!(
        caps.models
            .iter()
            .map(|m| m.model.clone())
            .collect::<BTreeSet<_>>(),
        names(6)
    );
    for cap in &caps.models {
        assert_eq!(
            cap.mode,
            crate::llm::LatestModels::family(&cap.model).unwrap()
        );
        assert_eq!(cap.efforts, vec!["low", "high"]);
    }
    let resolved = anthropic
        .resolve_turn(request("standard"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.route.selected_model, "claude-sonnet-6-0");
    assert_eq!(
        resolved.route.router_model.as_deref(),
        Some("claude-haiku-6-0")
    );
    assert_eq!(resolved.route.reasoning_effort, "high");
    assert_eq!(resolved.route.fallback, None);
    generation.store(7, std::sync::atomic::Ordering::SeqCst);
    anthropic.set_current_model_catalogue(&names(7));
    // The bound turn retains its snapshot even after a catalogue refresh.
    resolved
        .client
        .chat_tools(vec![ToolMessage::User("Answer".into())], &[])
        .await
        .unwrap();
    assert_eq!(
        bodies.lock().unwrap().last().unwrap().1["model"],
        "claude-sonnet-6-0"
    );
    let next = anthropic
        .resolve_turn(request("standard"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.route.selected_model, "claude-sonnet-7-0");
    assert_eq!(next.route.router_model.as_deref(), Some("claude-haiku-7-0"));
    let calls = bodies.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|(path, _)| path == "/anthropic/v1/models")
            .count(),
        2
    );
    let selector = &calls
        .iter()
        .find(|(_, body)| body["model"] == "claude-haiku-7-0")
        .unwrap()
        .1;
    assert_eq!(selector["max_tokens"], 1000);
    assert!(selector["output_config"].get("effort").is_none());
    let options = selector["output_config"]["format"]["schema"]["properties"]["selection"]["enum"]
        .as_array()
        .unwrap();
    assert!(options.contains(&json!("claude-sonnet-7-0::high")));
    assert!(!options.iter().any(|v| v.as_str().unwrap().contains("-6-0")));
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-712
// COUNTEREXAMPLE: a row retained for saved conversations hides the current
// Gemini Flash from discovery, so Settings shows its raw id and the Summary
// model menu omits it (issue #1101).
#[tokio::test]
async fn ut_pap_712_retained_row_never_hides_a_current_choice() {
    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let prior_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_1101_KEY", "synthetic-1101");
    let router = axum::Router::new().fallback(|uri: axum::http::Uri| async move {
        let provider = uri.path().split('/').nth(1).unwrap().to_string();
        axum::Json(catalogue(&provider, &["original", "future"]))
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // (provider, seed policy, whether the seed is the provider's Auto entry)
    for (provider, policy, automatic) in [
        ("gemini", "gemini-auto-router", true),
        ("anthropic", "anthropic-auto-router", true),
        ("gemini", "gemini-catalogue", false),
    ] {
        let mut seed = config(provider, format!("{base}/{provider}"));
        seed.api_key_env = Some("PAPYRUS_TEST_1101_KEY".into());
        seed.model = policy.into();
        let mut retained = seed.clone();
        retained.model = identity(provider, "future");
        let row = |id: &str, label: &str, c: &LlmConfig| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
            unavailable_reason: None,
            provider: provider.into(),
            web_search: false,
            file_upload: None,
            tool_loop: c.tool_loop,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                row("seed", "Provider choice", &seed),
                row("kept", "Kept for saved conversations", &retained),
            ],
            vec![seed.clone(), retained.clone()],
        );
        registry.refresh_hosted(provider, true).await;
        assert_eq!(registry.hosted_error(provider), None, "{provider}");
        let snapshot = registry.snapshot();
        let kept = snapshot.iter().find(|e| e.id == "kept").unwrap();
        assert_eq!(kept.label, "Kept for saved conversations");
        assert_eq!(kept.provider, provider);
        let current_id = format!("{provider}/{}", identity(provider, "future"));
        let current = snapshot.iter().find(|e| e.id == current_id);
        if automatic {
            // Under Auto the retained row is never offered, so discovery
            // supplies the current row the Auto routes resolve to.
            assert_eq!(registry.hosted_offered(kept), Some(false), "{provider}");
            let current = current.unwrap_or_else(|| panic!("{provider}: no {current_id}"));
            assert_eq!(current.provider, provider);
            assert!(current.client.is_some());
            assert_eq!(current.unavailable_reason, None);
            if provider == "gemini" {
                assert_eq!(
                    current.label,
                    format!("Label {}", identity(provider, "future"))
                );
            }
            assert_eq!(registry.hosted_offered(current), Some(false));
            assert!(!registry.hosted_automatic(current));
        } else {
            // Direct discovery offers the configured row itself; no duplicate.
            assert_eq!(registry.hosted_offered(kept), Some(true));
            assert!(current.is_none(), "duplicate {current_id}");
        }
        assert!(snapshot
            .iter()
            .any(|e| e.id == format!("{provider}/{}", identity(provider, "original"))));
    }
    std::env::remove_var("PAPYRUS_TEST_1101_KEY");
    match prior_guard {
        Some(v) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", v),
        None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-088 / UT-PAP-651
// COUNTEREXAMPLE: discovered grok-4.7 has `file_upload` null, so Papyrus tells
// the author it cannot read attached files (issue #1195).
#[tokio::test]
async fn ut_pap_651_discovered_rows_inherit_provider_file_types() {
    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let prior_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_1195_KEY", "synthetic-1195");
    let router = axum::Router::new().fallback(|uri: axum::http::Uri| async move {
        let provider = uri.path().split('/').nth(1).unwrap().to_string();
        let mut value = catalogue(&provider, &["original", "future"]);
        if provider == "xai" {
            // The second Grok lists text input only.
            value["models"][1]["input_modalities"] = json!(["text"]);
        }
        axum::Json(value)
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let declared = |types: &[&str]| {
        Some(crate::config::FileUploadCapability {
            mime_types: types.iter().map(|t| t.to_string()).collect(),
        })
    };
    let xai_types = ["application/pdf", "text/plain", "image/jpeg", "image/png"];
    let gemini_types = ["application/pdf", "image/png", "image/jpeg", "image/webp"];
    for (provider, policy, template, image_input, text_only) in [
        (
            "xai",
            "xai-catalogue",
            declared(&xai_types),
            declared(&xai_types),
            declared(&["application/pdf", "text/plain"]),
        ),
        ("xai", "xai-catalogue", None, None, None),
        (
            "gemini",
            "gemini-auto-router",
            declared(&gemini_types),
            declared(&gemini_types),
            declared(&gemini_types),
        ),
    ] {
        let mut seed = config(provider, format!("{base}/{provider}"));
        seed.api_key_env = Some("PAPYRUS_TEST_1195_KEY".into());
        seed.model = policy.into();
        seed.file_upload = template.clone();
        let registry = ModelRegistry::configured(
            vec![ModelEntry {
                id: "seed".into(),
                label: "Provider choice".into(),
                client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
                unavailable_reason: None,
                provider: provider.into(),
                web_search: false,
                file_upload: template.clone(),
                tool_loop: seed.tool_loop,
                blurb: None,
            }],
            vec![seed.clone()],
        );
        registry.refresh_hosted(provider, true).await;
        assert_eq!(registry.hosted_error(provider), None, "{provider}");
        let snapshot = registry.snapshot();
        let row = |name: &str| {
            let id = format!("{provider}/{}", identity(provider, name));
            snapshot
                .iter()
                .find(|e| e.id == id)
                .unwrap_or_else(|| panic!("no {id}"))
                .file_upload
                .clone()
        };
        assert_eq!(row("original"), image_input, "{provider} image-input row");
        assert_eq!(row("future"), text_only, "{provider} second row");
    }
    std::env::remove_var("PAPYRUS_TEST_1195_KEY");
    match prior_guard {
        Some(v) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", v),
        None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
    }
    server.abort();
}

fn kimi(id: &str, efforts: Value, input: &[&str]) -> Value {
    json!({
        "id": id, "object": "model", "owned_by": "moonshot",
        "context_length": 1048576,
        "modalities": {"input": input, "output": ["text"]},
        "reasoning": {"type": "only", "effort": {"valid": efforts, "default": "max"}},
    })
}

fn deepseek(id: &str, name: &str, input: &[&str], output: &[&str], efforts: Value) -> Value {
    json!({
        "id": id, "object": "model", "owned_by": "deepseek", "name": name,
        "context_window": 524288, "max_output_tokens": 393216,
        "input_modalities": input, "output_modalities": output,
        "effort": {"supported_levels": efforts, "default_level": "high"},
    })
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-745
// COUNTEREXAMPLE: Moonshot lists kimi-k3.1-pro and Papyrus never offers it,
// because only Gemini, xAI, Anthropic and OpenAI were ever asked (issue #1206);
// or a K2 model without the reasoning-effort contract is offered and fails.
#[tokio::test]
async fn ut_pap_745_moonshot_and_deepseek_discover_usable_models() {
    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let prior_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_1206_KEY", "synthetic-1206");
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let observed = seen.clone();
    let router = axum::Router::new().fallback(
        move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
            let observed = observed.clone();
            async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                observed.lock().unwrap().push((uri.path().to_owned(), auth));
                let efforts = json!(["low", "high", "max"]);
                let all = ["image", "video", "text"];
                axum::Json(if uri.path().starts_with("/moonshot/") {
                    json!({"object": "list", "data": [
                        kimi("kimi-k3", efforts.clone(), &all),
                        kimi("kimi-k3.1-pro", efforts.clone(), &all),
                        kimi("kimi-k3.2-pro", efforts.clone(), &all),
                        kimi("kimi-k3.1-pro-highspeed", efforts.clone(), &["text", "image"]),
                        kimi("kimi-k2.7-code", json!(null), &all),
                        kimi("kimi-k2.6", json!(null), &all),
                        kimi("moonshot-v1-8k", efforts.clone(), &["text"]),
                    ]})
                } else {
                    json!({"object": "list", "data": [
                        deepseek("deepseek-flash", "DeepSeek-V4.1-Flash", &["text", "image"], &["text"], efforts.clone()),
                        deepseek("deepseek-v4-pro", "DeepSeek-V4-Pro", &["text"], &["text"], efforts.clone()),
                        deepseek("deepseek-v4.1-pro", "DeepSeek-V4.1-Pro", &["text"], &["text"], efforts.clone()),
                        deepseek("deepseek-v5-flash", "DeepSeek-V5-Flash", &["text"], &["text"], efforts.clone()),
                        deepseek("deepseek-embed", "DeepSeek-Embed", &["text"], &["embedding"], efforts.clone()),
                    ]})
                })
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let declared = |types: &[&str]| crate::config::FileUploadCapability {
        mime_types: types.iter().map(|t| t.to_string()).collect(),
    };
    let kimi_types = ["image/jpeg", "image/png", "video/mp4", "video/quicktime"];
    let template = |provider: &str, model: &str, types: Option<&[&str]>| {
        let mut seed = config(provider, format!("{base}/{provider}"));
        seed.api_key_env = Some("PAPYRUS_TEST_1206_KEY".into());
        seed.model = model.into();
        seed.thinking_level = None;
        seed.file_upload = types.map(declared);
        seed
    };
    let row = |seed: &LlmConfig, id: &str| ModelEntry {
        id: id.into(),
        label: "Configured".into(),
        client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
        unavailable_reason: None,
        provider: seed.provider.clone(),
        web_search: false,
        file_upload: seed.file_upload.clone(),
        tool_loop: seed.tool_loop,
        blurb: None,
    };

    // (1) Moonshot: only the K3 contract is admitted, newest per tier/speed.
    let seed = template("moonshot", "kimi-k3", Some(&kimi_types));
    let registry = ModelRegistry::configured(vec![row(&seed, "kimi")], vec![seed.clone()]);
    // A turn naming a not-yet-discovered model loads its provider's catalogue.
    registry
        .ensure_catalogue(Some("moonshot/kimi-k3.2-pro"))
        .await;
    assert_eq!(registry.hosted_error("moonshot"), None);
    let snapshot = registry.snapshot();
    let discovered: Vec<_> = snapshot
        .iter()
        .filter(|e| e.id.starts_with("moonshot/"))
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(
        discovered,
        ["moonshot/kimi-k3.1-pro-highspeed", "moonshot/kimi-k3.2-pro"]
    );
    let configured = snapshot.iter().find(|e| e.id == "kimi").unwrap();
    assert_eq!(registry.hosted_offered(configured), Some(true));
    assert!(configured.client.is_some());
    let entry = |id: &str| snapshot.iter().find(|e| e.id == id).unwrap();
    let pro = entry("moonshot/kimi-k3.2-pro");
    assert_eq!(pro.label, "Kimi K3.2 Pro");
    assert_eq!(pro.file_upload, Some(declared(&kimi_types)));
    assert!(pro.client.is_some() && !pro.web_search);
    assert_eq!(registry.hosted_offered(pro), Some(true));
    let fast = entry("moonshot/kimi-k3.1-pro-highspeed");
    assert_eq!(fast.label, "Kimi K3.1 Pro Highspeed");
    assert_eq!(
        fast.file_upload,
        Some(declared(&["image/jpeg", "image/png"]))
    );
    assert!(fast.client.is_some() && !fast.web_search);
    // Context limit comes from the catalogue, not the template's 99999.
    let pro_context = registry.hosted.read().unwrap()["moonshot"]
        .entries
        .iter()
        .find(|e| e.id == "moonshot/kimi-k3.2-pro")
        .and_then(|e| e.client.as_ref())
        .and_then(|c| c.context_window());
    assert_eq!(pro_context, Some(1048576));

    // (3) DeepSeek: text in/out with stated efforts; the alias wins its tier,
    // and a superseded configured row is no longer offered.
    let seed = template("deepseek", "deepseek-v4-pro", Some(&["image/png"]));
    let registry = ModelRegistry::configured(vec![row(&seed, "v4")], vec![seed.clone()]);
    // A turn naming a configured row loads that row's provider catalogue.
    registry.ensure_catalogue(Some("v4")).await;
    assert_eq!(registry.hosted_error("deepseek"), None);
    let snapshot = registry.snapshot();
    let discovered: Vec<_> = snapshot
        .iter()
        .filter(|e| e.id.starts_with("deepseek/"))
        .map(|e| (e.id.as_str(), e.label.as_str(), e.file_upload.clone()))
        .collect();
    assert_eq!(
        discovered,
        [
            (
                "deepseek/deepseek-flash",
                "DeepSeek-V4.1-Flash",
                Some(declared(&["image/png"]))
            ),
            ("deepseek/deepseek-v4.1-pro", "DeepSeek-V4.1-Pro", None),
        ]
    );
    let configured = snapshot.iter().find(|e| e.id == "v4").unwrap();
    assert_eq!(registry.hosted_offered(configured), Some(false));
    assert!(configured.client.is_none());

    // (4) Exact paths and the bearer credential.
    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        [
            (
                "/moonshot/v1/models".to_owned(),
                "Bearer synthetic-1206".to_owned()
            ),
            (
                "/deepseek/models".to_owned(),
                "Bearer synthetic-1206".to_owned()
            ),
        ]
    );
    std::env::remove_var("PAPYRUS_TEST_1206_KEY");
    match prior_guard {
        Some(v) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", v),
        None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-745
// COUNTEREXAMPLE: a Moonshot record whose effort list is a string is silently
// skipped or admitted instead of failing the whole catalogue.
#[test]
fn ut_pap_745_malformed_moonshot_effort_fails_refresh() {
    let good = json!({"data": [kimi("kimi-k3.1-pro", json!(["low", "high", "max"]), &["text"])]});
    assert_eq!(page("moonshot", &good).unwrap().0.len(), 1);
    let bad = json!({"data": [kimi("kimi-k3.1-pro", json!("max"), &["text"])]});
    assert_eq!(
        page("moonshot", &bad).unwrap_err(),
        "moonshot returned an invalid model catalogue. Refresh models to retry."
    );
    let bad =
        json!({"data": [deepseek("deepseek-flash", "Flash", &["text"], &["text"], json!([1]))]});
    assert!(page("deepseek", &bad).is_err());
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-745
// COUNTEREXAMPLE: a new adapter is added to KNOWN_PROVIDERS and only ever
// offers the rows written into papyrus.yaml.
#[test]
fn ut_pap_745_every_adapter_discovers_or_is_exempt() {
    let exempt: Vec<_> = crate::config::DISCOVERY_EXEMPT
        .iter()
        .map(|(provider, _)| *provider)
        .collect();
    assert_eq!(exempt, ["mistralrs", "prism", "ollama"]);
    for provider in crate::config::KNOWN_PROVIDERS {
        let ways = [
            PROVIDERS.contains(provider),
            *provider == "ollama-cloud",
            exempt.contains(provider),
        ];
        assert_eq!(
            ways.iter().filter(|w| **w).count(),
            1,
            "{provider} must discover its models or carry a named exemption"
        );
    }
    assert!(crate::config::DISCOVERY_EXEMPT
        .iter()
        .all(|(_, reason)| !reason.trim().is_empty()));
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-769
// COUNTEREXAMPLE: the pre-#995 registry fetches only the first same-provider
// row's endpoint with its (missing) key and applies that "API key missing"
// error to a later custom row with its own origin and valid account, which
// becomes unavailable; or the provider's own key replaces the custom row's.
#[tokio::test]
async fn ut_pap_769_each_configured_scope_answers_for_its_own_rows() {
    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let prior_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::remove_var("PAPYRUS_TEST_995_DEFAULT_KEY");
    std::env::set_var("PAPYRUS_TEST_995_CUSTOM_KEY", "synthetic-995");
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let observed = seen.clone();
    let router = axum::Router::new().fallback(
        move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
            let observed = observed.clone();
            async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                observed.lock().unwrap().push((uri.path().to_owned(), auth));
                axum::Json(catalogue("xai", &["original"]))
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // The bundled default comes first and has no key; the custom row follows
    // with its own origin and its own key variable.
    let mut shipped = config("xai", format!("{base}/default"));
    shipped.api_key_env = Some("PAPYRUS_TEST_995_DEFAULT_KEY".into());
    let mut custom = config("xai", format!("{base}/custom"));
    custom.api_key_env = Some("PAPYRUS_TEST_995_CUSTOM_KEY".into());
    let row = |seed: &LlmConfig, id: &str, available: bool| ModelEntry {
        id: id.into(),
        label: id.into(),
        client: available.then(|| {
            Arc::new(crate::llm::ScriptedClient::from_text("ok")) as Arc<dyn crate::llm::LlmClient>
        }),
        unavailable_reason: (!available).then(|| "API key missing".into()),
        provider: seed.provider.clone(),
        web_search: false,
        file_upload: seed.file_upload.clone(),
        tool_loop: seed.tool_loop,
        blurb: None,
    };
    let registry = ModelRegistry::configured(
        vec![
            row(&shipped, "shipped", false),
            row(&custom, "custom", true),
        ],
        vec![shipped.clone(), custom.clone()],
    );
    registry.refresh_hosted("xai", true).await;

    // Only the scope with a key was fetched, with exactly its own credential.
    let requests = seen.lock().unwrap().clone();
    assert!(!requests.is_empty());
    assert!(
        requests
            .iter()
            .all(|(path, auth)| path.starts_with("/custom/") && auth == "Bearer synthetic-995"),
        "{requests:?}"
    );
    // The default's missing key stays honest and stays its own.
    assert!(registry
        .hosted_error("xai")
        .unwrap()
        .contains("API key missing"));
    assert!(registry
        .hosted_entry_error("shipped", "xai")
        .unwrap()
        .contains("API key missing"));
    assert_eq!(registry.hosted_entry_error("custom", "xai"), None);
    let snapshot = registry.snapshot();
    let entry = |id: &str| snapshot.iter().find(|e| e.id == id).unwrap().clone();
    let valid = entry("custom");
    assert!(valid.client.is_some(), "{:?}", valid.unavailable_reason);
    assert_eq!(valid.unavailable_reason, None);
    assert_eq!(registry.hosted_offered(&valid), Some(true));
    assert!(entry("shipped").client.is_none());
    assert!(
        !snapshot.iter().any(|e| e.id.starts_with("xai/")),
        "discovered rows belong to the canonical scope, which has no catalogue"
    );

    // Setting the provider's own (absent) key touches only the rows that read
    // that account; the custom row keeps its client.
    registry.refresh_provider_with_key("xai", None).unwrap();
    let after = registry.snapshot();
    let kept = after.iter().find(|e| e.id == "custom").unwrap();
    // Invalidation leaves the custom scope unloaded until it refreshes again.
    assert!(registry.hosted_entry_error("custom", "xai").is_none());
    registry.refresh_hosted("xai", true).await;
    let refreshed = registry.snapshot();
    let custom_row = refreshed.iter().find(|e| e.id == "custom").unwrap();
    assert!(
        custom_row.client.is_some(),
        "{:?} / {:?}",
        kept.unavailable_reason,
        custom_row.unavailable_reason
    );
    assert!(refreshed
        .iter()
        .find(|e| e.id == "shipped")
        .unwrap()
        .client
        .is_none());

    std::env::remove_var("PAPYRUS_TEST_995_CUSTOM_KEY");
    match prior_guard {
        Some(v) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", v),
        None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-922
// COUNTEREXAMPLE: `gemini-4-carbon` is absent from the reduced catalogue, a new Claude
// family or OpenAI tier is dropped, or `gemini-4.8-flash-tts` is offered.
#[test]
fn ut_pap_922_discovery_admits_published_families() {
    let cases: Vec<(&str, Vec<&str>, Vec<&str>)> = vec![
        (
            "gemini",
            vec![
                "gemini-4-carbon",
                "gemini-4-argon",
                "gemini-4.7-flash",
                "gemini-4.8-flash",
                "gemini-3.5-flash-lite",
                "gemini-4-flash-lite-preview",
                "gemini-3.1-carbon",
                "gemini-4.8-flash-tts",
                "gemini-4.8-flash-lite-tts",
                "gemini-4.5-transcribe",
                "gemini-4.8-live",
                "gemini-4.8-live-extended-thinking",
                "gemini-4.5-live-translate-preview",
                "gemini-4-flash-image",
                "gemini-4-pro-preview-customtools",
                "gemini-4.8-flash-native-audio",
            ],
            vec![
                "gemini-4-carbon",
                "gemini-4-argon",
                "gemini-4.8-flash",
                "gemini-4-flash-lite-preview",
            ],
        ),
        (
            "anthropic",
            vec![
                "claude-opus-5-5",
                "claude-mythos-1",
                "claude-mythos-1-1",
                "claude-mythos-1-1-20261101",
            ],
            vec!["claude-opus-5-5", "claude-mythos-1-1"],
        ),
        (
            "openai",
            vec![
                "gpt-6-luna",
                "gpt-6.1-nova",
                "gpt-6-nova-2026-10-01",
                "gpt-5.5",
                "gpt-5.5-pro",
                "gpt-image-2",
            ],
            vec!["gpt-6-luna", "gpt-6.1-nova"],
        ),
    ];
    for (provider, ids, expected) in cases {
        let (models, _) = page(provider, &catalogue(provider, &ids)).unwrap();
        let raw: BTreeMap<_, _> = models.into_iter().map(|m| (m.id.clone(), m)).collect();
        let expected: BTreeMap<_, _> = expected
            .into_iter()
            .map(|id| (id.to_owned(), raw[id].clone()))
            .collect();
        assert_eq!(latest::select(provider, raw), expected, "{provider}");
    }
    for (id, family) in [
        ("gemini-4-carbon", Some("carbon")),
        ("gemini-4-flash-lite-preview-2026-10-01", Some("flash-lite")),
        ("gemini-5-nova-max", Some("nova-max")),
        ("gemini-3.1-carbon", None),
        ("gemini-4-carbon-tts", None),
        ("gemini-carbon-latest", None),
    ] {
        assert_eq!(crate::config::gemini_authoring_family(id), family, "{id}");
    }
}

#[test]
fn ut_pap_1126_gemini_image_model_discovery_and_ranking() {
    // CONFORMANCE: REQ-PAP-439 / UT-PAP-1126
    // COUNTEREXAMPLE: select_gemini_image_model picks a retired imagen-* model,
    // prefers -preview or flash-lite over stable pro/nano-banana, or
    // gemini_authoring_family admits an image model into the writing-model picker.
    use crate::config::{gemini_authoring_family, select_gemini_image_model};

    let retired_only = [
        "imagen-3.0-generate-002",
        "imagen-4.0-generate-001",
        "gemini-4-pro",
        "gemini-4-flash",
        "gemini-4-pro-tts",
        "gemini-embedding-001",
    ];
    assert_eq!(select_gemini_image_model(retired_only), None);

    let mut catalogue = vec![
        "imagen-4.0-generate-001",
        "gemini-4-pro",
        "gemini-3.1-flash-lite-image",
        "gemini-3.1-flash-image",
        "gemini-nano-banana-2.1",
        "gemini-3-pro-image-preview",
        "gemini-3-pro-image",
        "gemini-4-pro-image",
    ];
    for id in [
        "gemini-3.1-flash-lite-image",
        "gemini-3.1-flash-image",
        "gemini-nano-banana-2.1",
        "gemini-3-pro-image-preview",
        "gemini-3-pro-image",
        "gemini-4-pro-image",
    ] {
        assert_eq!(
            gemini_authoring_family(id),
            None,
            "{id} must stay out of writing picker"
        );
    }

    assert_eq!(
        select_gemini_image_model(catalogue.iter().copied()),
        Some("gemini-4-pro-image")
    );
    catalogue.pop();
    assert_eq!(
        select_gemini_image_model(catalogue.iter().copied()),
        Some("gemini-3-pro-image")
    );
    catalogue.pop();
    assert_eq!(
        select_gemini_image_model(catalogue.iter().copied()),
        Some("gemini-3-pro-image-preview")
    );
    catalogue.pop();
    assert_eq!(
        select_gemini_image_model(catalogue.iter().copied()),
        Some("gemini-nano-banana-2.1")
    );
    catalogue.pop();
    assert_eq!(
        select_gemini_image_model(catalogue.iter().copied()),
        Some("gemini-3.1-flash-image")
    );
    catalogue.pop();
    assert_eq!(
        select_gemini_image_model(catalogue.iter().copied()),
        Some("gemini-3.1-flash-lite-image")
    );

    // Registry integration: image model stays out of offered writing choices while resolving for illustrations.
    let registry = ModelRegistry::fixed(vec![ModelEntry {
        id: "gemini/gemini-3-pro-image".into(),
        label: "Gemini 3 Pro Image".into(),
        client: None,
        unavailable_reason: None,
        tool_loop: crate::config::ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 3,
            max_stale_reads: 6,
            max_no_progress_writes: 3,
            max_request_chars: 0,
        },
        file_upload: None,
        provider: "gemini".into(),
        web_search: false,
        blurb: None,
    }]);
    registry.load_catalogue_for_tests(
        "gemini",
        &[
            "gemini-4-pro",
            "gemini-3-pro-image",
            "imagen-4.0-generate-001",
        ],
    );
    assert_eq!(
        registry.cached_gemini_image_model().as_deref(),
        Some("gemini-3-pro-image")
    );
    let entry = registry.snapshot().into_iter().next().unwrap();
    assert_eq!(registry.hosted_offered(&entry), Some(false));
}

#[tokio::test]
async fn ut_pap_1126_gemini_image_model_live_catalogue_discovery() {
    // CONFORMANCE: REQ-PAP-439 / UT-PAP-1126
    // COUNTEREXAMPLE: latest::select("gemini", ...) strips gemini-3.1-flash-image-preview
    // from HostedCatalogue before cached_gemini_image_model / resolve_gemini_image_target can see it.
    let router = axum::Router::new().route(
        "/v1beta/models",
        axum::routing::get(|| async {
            axum::Json(json!({
                "models": [
                    {
                        "name": "models/gemini-4.8-flash",
                        "displayName": "Gemini 4.8 Flash",
                        "supportedGenerationMethods": ["generateContent"]
                    },
                    {
                        "name": "models/gemini-3.1-flash-image-preview",
                        "displayName": "Gemini 3.1 Flash Image",
                        "supportedGenerationMethods": ["generateContent"]
                    }
                ]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
        .lock()
        .await;
    let previous_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
    let previous_secret = std::env::var("PAPYRUS_TEST_971_KEY").ok();
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_971_KEY", "synthetic-image-discovery-key");

    let cfg = config("gemini", base.clone());
    let entry = ModelEntry {
        id: "seed-gemini".into(),
        label: "Google Gemini".into(),
        client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
        unavailable_reason: None,
        provider: "gemini".into(),
        web_search: false,
        file_upload: None,
        tool_loop: cfg.tool_loop,
        blurb: None,
    };
    let registry = ModelRegistry::configured(vec![entry], vec![cfg]);
    let (resolved_url, resolved_key, resolved_model) =
        registry.resolve_gemini_image_target().await.unwrap();
    assert_eq!(resolved_url, base);
    assert_eq!(resolved_key, "synthetic-image-discovery-key");
    assert_eq!(resolved_model, "gemini-3.1-flash-image-preview");
    assert!(
        registry.snapshot().iter().all(|m| !m.id.contains("image")),
        "image model must stay excluded from writing-model picker"
    );

    if let Some(prev) = previous_secret {
        std::env::set_var("PAPYRUS_TEST_971_KEY", prev);
    } else {
        std::env::remove_var("PAPYRUS_TEST_971_KEY");
    }
    if let Some(prev) = previous_guard {
        std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", prev);
    } else {
        std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER");
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-1131
// COUNTEREXAMPLE: A hosted catalogue page containing a record with omitted optional
// capability metadata alongside a valid authoring model fails instead of skipping it,
// or admits malformed present values.
#[test]
fn ut_pap_1131_hosted_catalogues_skip_absent_capability_metadata() {
    // 1. Gemini: omitted or null supportedGenerationMethods skips record cleanly.
    let gemini_payload = json!({
        "models": [
            {
                "name": "models/gemini-4-neon",
                "displayName": "Gemini 4 Neon",
                "inputTokenLimit": 1000000,
                "supportedGenerationMethods": ["generateContent"]
            },
            {
                "name": "models/genie-4",
                "displayName": "Genie 4"
            },
            {
                "name": "models/genie-4-null",
                "displayName": "Genie 4 Null",
                "supportedGenerationMethods": null
            }
        ]
    });
    let (models, cursor) = page("gemini", &gemini_payload)
        .expect("gemini absent supportedGenerationMethods must skip, not poison catalogue");
    assert_eq!(cursor, None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gemini-4-neon");
    for bad in [json!("generateContent"), json!([42])] {
        let mut malformed = catalogue("gemini", &["gemini-4-neon"]);
        malformed["models"][0]["supportedGenerationMethods"] = bad;
        assert!(page("gemini", &malformed).is_err());
    }

    // 2. xAI: omitted or null input_modalities / output_modalities skips record cleanly.
    let xai_payload = json!({
        "models": [
            {
                "id": "grok-4",
                "input_modalities": ["text", "image"],
                "output_modalities": ["text"],
                "max_prompt_length": 23456,
                "created": 123
            },
            {
                "id": "grok-no-input",
                "output_modalities": ["text"]
            },
            {
                "id": "grok-no-output",
                "input_modalities": ["text"]
            },
            {
                "id": "grok-null-input",
                "input_modalities": null,
                "output_modalities": ["text"]
            }
        ]
    });
    let (models, cursor) =
        page("xai", &xai_payload).expect("xai absent modalities must skip, not poison catalogue");
    assert_eq!(cursor, None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "grok-4");
    for field in ["input_modalities", "output_modalities"] {
        for bad in [json!("text"), json!([42])] {
            let mut malformed = catalogue("xai", &["grok-4"]);
            malformed["models"][0][field] = bad;
            assert!(page("xai", &malformed).is_err());
        }
    }

    // 3. Anthropic: omitted max_tokens / max_input_tokens key skips record cleanly,
    // while explicit null / 0 / -1 / non-integer still fails closed.
    let anthropic_payload = json!({
        "data": [
            {
                "id": "claude-sonnet-4-6",
                "display_name": "Claude Sonnet 4.6",
                "type": "model",
                "max_input_tokens": 200000,
                "max_tokens": 64000
            },
            {
                "id": "claude-no-max-tokens",
                "display_name": "Claude No Max Tokens",
                "type": "model",
                "max_input_tokens": 200000
            },
            {
                "id": "claude-no-max-input",
                "display_name": "Claude No Max Input",
                "type": "model",
                "max_tokens": 64000
            }
        ],
        "has_more": false
    });
    let (models, cursor) = page("anthropic", &anthropic_payload)
        .expect("anthropic omitted limit keys must skip, not poison catalogue");
    assert_eq!(cursor, None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "claude-sonnet-4-6");
    for field in ["max_tokens", "max_input_tokens"] {
        for bad in [json!(null), json!(0), json!(-1), json!("10")] {
            let mut malformed = catalogue("anthropic", &["claude-sonnet-4-6"]);
            malformed["data"][0][field] = bad;
            assert!(page("anthropic", &malformed).is_err());
        }
    }

    // 4. Moonshot: omitted reasoning / modalities skips record cleanly.
    let moonshot_payload = json!({
        "data": [
            kimi("kimi-k3-1", json!(["low", "high", "max"]), &["text", "image"]),
            { "id": "kimi-specialist-no-caps" }
        ]
    });
    let (models, cursor) =
        page("moonshot", &moonshot_payload).expect("moonshot absent capability metadata must skip");
    assert_eq!(cursor, None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "kimi-k3-1");
    let mut bad_moonshot = catalogue("moonshot", &["kimi-k3-1"]);
    bad_moonshot["data"][0]["modalities"]["input"] = json!("text");
    assert!(page("moonshot", &bad_moonshot).is_err());

    // 5. DeepSeek: omitted input_modalities / effort skips record cleanly.
    let deepseek_payload = json!({
        "data": [
            deepseek(
                "deepseek-chat",
                "DeepSeek Chat",
                &["text", "image"],
                &["text"],
                json!(["low", "high", "max"])
            ),
            { "id": "deepseek-specialist-no-caps", "name": "Specialist" }
        ]
    });
    let (models, cursor) =
        page("deepseek", &deepseek_payload).expect("deepseek absent capability metadata must skip");
    assert_eq!(cursor, None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "deepseek-chat");
    let mut bad_deepseek = catalogue("deepseek", &["deepseek-chat"]);
    bad_deepseek["data"][0]["output_modalities"] = json!([42]);
    assert!(page("deepseek", &bad_deepseek).is_err());

    // 6. OpenAI: minimal record with only valid id is admitted.
    let openai_payload = json!({
        "data": [
            { "id": "gpt-5" }
        ]
    });
    let (models, cursor) =
        page("openai", &openai_payload).expect("openai minimal id record must succeed");
    assert_eq!(cursor, None);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gpt-5");
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-1266
// COUNTEREXAMPLE: `gemini-helium` or `gemini-helium-preview` is rejected by
// `gemini_authoring_family` or `latest::select`, a legacy unversioned alias like
// `gemini-pro`/`gemini-flash` enters the catalogue, `gemini-4-helium` beats
// `gemini-helium`, or `gemini-helium-image` enters writing-model routing.
#[test]
fn ut_pap_1266_smart_gemini_discovery_and_helium() {
    use crate::config::{gemini_authoring_family, select_gemini_image_model};

    for (id, expected_family) in [
        ("gemini-helium", Some("helium")),
        ("gemini-helium-preview", Some("helium")),
        ("gemini-helium-preview-2026-12-18", Some("helium")),
        ("gemini-helium-2026-12", Some("helium")),
        ("gemini-helium-2", Some("helium")),
        ("gemini-4-helium", Some("helium")),
        ("gemini-neon", Some("neon")),
        ("gemini-lithium", Some("lithium")),
        ("gemini-4.5-pro", Some("pro")),
        // Legacy pre-4 unversioned aliases stay excluded
        ("gemini-pro", None),
        ("gemini-pro-vision", None),
        ("gemini-flash", None),
        ("gemini-flash-lite", None),
        ("gemini-ultra", None),
        ("gemini-nano", None),
        ("gemini-exp-1206", None),
        // Below-floor versioned and specialist/research variants stay excluded
        ("gemini-3.5-flash", None),
        ("gemini-3.1-pro-preview", None),
        ("gemini-nano-banana", None),
        ("gemini-nano-banana-2.1", None),
        ("gemini-helium-image", None),
        ("gemini-helium-tts", None),
        ("gemini-helium-live", None),
        ("gemini-carbon-latest", None),
        ("gemini-deep-research-pro-preview", None),
    ] {
        assert_eq!(gemini_authoring_family(id), expected_family, "{id}");
    }

    let raw = [
        "gemini-4-neon",
        "gemini-neon",
        "gemini-helium-preview",
        "gemini-helium",
        "gemini-helium-2026-12",
        "gemini-helium-2",
        "gemini-helium-1.5",
        "gemini-4-helium",
        "gemini-4.8-flash",
        "gemini-4.8-flash-preview",
        "gemini-4.7-flash",
        "gemini-pro",
        "gemini-flash",
        "gemini-helium-image",
    ];
    let (models, _) = page("gemini", &catalogue("gemini", &raw)).unwrap();
    let source: BTreeMap<_, _> = models
        .into_iter()
        .map(|model| (model.id.clone(), model))
        .collect();
    let expected: BTreeMap<_, _> = ["gemini-neon", "gemini-helium", "gemini-4.8-flash"]
        .into_iter()
        .map(|id| (id.to_owned(), source[id].clone()))
        .collect();
    assert_eq!(latest::select("gemini", source), expected);

    let suffix_raw = [
        "gemini-4-helium",
        "gemini-helium-1.5",
        "gemini-helium-2-preview",
        "gemini-helium-2",
    ];
    let (suffix_models, _) = page("gemini", &catalogue("gemini", &suffix_raw)).unwrap();
    let suffix_source: BTreeMap<_, _> = suffix_models
        .into_iter()
        .map(|model| (model.id.clone(), model))
        .collect();
    assert_eq!(
        latest::select("gemini", suffix_source)
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["gemini-helium-2"]
    );

    assert_eq!(
        select_gemini_image_model([
            "gemini-helium",
            "gemini-4-pro-image",
            "gemini-helium-image-preview",
            "gemini-helium-image",
        ]),
        Some("gemini-helium-image")
    );
}

#[test]
fn ut_pap_1283_openai_models_schema_and_regional_lock() {
    // CONFORMANCE: REQ-PAP-474 / UT-PAP-1283
    // COUNTEREXAMPLE: hidden models appear in the catalogue, `models` schema is
    // rejected, or `chatgpt_oauth` routes to a regional endpoint or overwrites the
    // saved API-key region preference.
    let body = json!({
        "models": [
            {
                "slug": "gpt-6.3-astra",
                "display_name": "GPT-6.3-Astra",
                "visibility": "list",
                "context_window": 400000,
                "input_modalities": ["text", "image"]
            },
            {
                "slug": "gpt-5.6-terra",
                "display_name": "GPT-5.6-Terra",
                "visibility": "hide",
                "context_window": 400000,
                "input_modalities": ["text"]
            },
            {
                "slug": "gpt-6-luna",
                "display_name": "GPT-6-Luna",
                "visibility": "list",
                "context_window": 200000,
                "input_modalities": ["text"]
            }
        ]
    });
    let (models, next) = page("openai", &body).unwrap();
    assert_eq!(next, None);
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["gpt-6.3-astra", "gpt-6-luna"]);
    assert_eq!(models[0].label, "GPT-6.3-Astra");
    assert_eq!(models[0].context, Some(400000));
    assert!(models[0].images);
    assert!(!models[1].images);

    // Legacy `data` schema remains accepted for API-key mode.
    let legacy = json!({
        "data": [{ "id": "gpt-5.6-terra", "display_name": "GPT-5.6-Terra" }]
    });
    let (legacy_models, _) = page("openai", &legacy).unwrap();
    assert_eq!(legacy_models.len(), 1);
    assert_eq!(legacy_models[0].id, "gpt-5.6-terra");

    // Regional endpoint lock under chatgpt_oauth preserves saved API-key region.
    use crate::openai_oauth::OAuthSecretStore;
    let store = std::sync::Arc::new(crate::openai_oauth::MemorySecretStore::new());
    let oauth = crate::openai_oauth::OpenAiOAuthManager::with_store_and_discovery(
        store.clone(),
        "http://127.0.0.1:9/discovery".into(),
        true,
        None,
    );
    store
        .set(
            crate::openai_oauth::SESSION_ACCOUNT,
            &json!({
                "issuer": "https://auth.openai.com",
                "token_endpoint": "https://auth.openai.com/token",
                "client_id": "oaiapp_test",
                "access_token": "at_valid",
                "refresh_token": "rt_valid",
                "expires_at": 4_102_444_800u64,
                "scope": crate::openai_oauth::SCOPE
            })
            .to_string(),
        )
        .unwrap();
    let cfg = config("openai", "https://api.openai.com".into());
    let entry = ModelEntry {
        id: "openai/auto".into(),
        label: "OpenAI".into(),
        client: None,
        unavailable_reason: None,
        tool_loop: cfg.tool_loop,
        file_upload: None,
        provider: "openai".into(),
        web_search: true,
        blurb: None,
    };
    let registry =
        ModelRegistry::configured(vec![entry], vec![cfg.clone()]).with_openai_oauth(oauth);
    let mut regions = BTreeMap::new();
    regions.insert("openai".to_owned(), "eu".to_owned());
    registry.set_provider_endpoints(regions).unwrap();
    // Explicit ApiKey mode uses the saved EU regional endpoint even when OAuth is stored.
    registry
        .set_openai_auth_mode(Some(crate::openai_oauth::OpenAiAuthMode::ApiKey))
        .unwrap();
    assert_eq!(
        registry.effective_config(&cfg).url,
        "https://eu.api.openai.com"
    );

    registry
        .set_openai_auth_mode(Some(crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth))
        .unwrap();
    assert_eq!(
        registry.effective_config(&cfg).url,
        "https://api.openai.com"
    );

    let mut loopback = cfg.clone();
    loopback.url = "http://127.0.0.1:12345".into();
    assert_eq!(
        registry.effective_config(&loopback).url,
        "http://127.0.0.1:12345",
        "custom loopback test URLs remain preserved"
    );

    registry
        .set_openai_auth_mode(Some(crate::openai_oauth::OpenAiAuthMode::ApiKey))
        .unwrap();
    assert_eq!(
        registry.effective_config(&cfg).url,
        "https://eu.api.openai.com",
        "saved API-key region preference must remain intact"
    );
}
