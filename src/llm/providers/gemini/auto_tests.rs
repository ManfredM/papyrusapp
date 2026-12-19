use super::*;
use crate::llm::{ToolChatResponse, TurnSelection};
use std::sync::{Arc, Mutex};

fn names() -> BTreeSet<String> {
    BTreeSet::from([
        "gemini-4.8-flash".into(),
        "gemini-4.5-flash-lite".into(),
        "gemini-4.5-pro-preview".into(),
        "gemini-4-argon".into(),
    ])
}
fn request(mode: &str) -> TurnRouteRequest {
    TurnRouteRequest {
        instruction: "Revise the supplied document".into(),
        selection: TurnSelection {
            mode: mode.into(),
            reasoning_effort: None,
        },
        insight: Some("current insight".into()),
        document_context: Some("exact document context".into()),
        source_context: Some("source inventory".into()),
        visible_history: vec![],
        scope: None,
        available_tools: vec![ToolSpec {
            name: "read_document".into(),
            description: "Read exact document".into(),
            parameters: json!({"type":"object"}),
        }],
    }
}
fn response(text: &str) -> Value {
    json!({"status":"completed","steps":[{"type":"model_output","content":[{"type":"text","text":text}]}],"usage":{"total_input_tokens":17,"total_output_tokens":3,"total_tokens":20,"total_cached_tokens":2}})
}
fn expected_usage() -> Option<TokenUsage> {
    parse_usage(&response(""))
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: an unfiltered raw snapshot admits an old numeric family,
// treats 3.10 as 3.1, advertises an alias/specialist, or invents effort fields.
#[tokio::test]
async fn ut_pap_651_gemini_floor_raw_snapshot_matrix() {
    let client = GeminiAutoClient::new("http://127.0.0.1:1".into(), "synthetic".into(), false);
    for family in ["flash-lite", "flash", "pro", "argon"] {
        for (version, eligible) in [
            ("2.5", false),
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
            ("999999999999999999999999999999", false),
        ] {
            for suffix in [
                "",
                "-preview",
                "-preview-2026-10-14",
                "-image",
                "-live",
                "-preview-customtools",
            ] {
                let id = format!("gemini-{version}-{family}{suffix}");
                let eligible =
                    eligible && ["", "-preview", "-preview-2026-10-14"].contains(&suffix);
                client.set_current_model_catalogue(&BTreeSet::from([id.clone()]));
                assert_eq!(client.auto_policy_is_current(), Some(eligible), "{id}");
                assert_eq!(
                    serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
                    if eligible {
                        json!({"automatic":true,"models":[{"mode":family,"model":id,"efforts":["low","medium","high"]}]})
                    } else {
                        json!({"automatic":false,"models":[]})
                    },
                    "{id}"
                );
            }
        }
        client.set_current_model_catalogue(&BTreeSet::from([format!("gemini-{family}-latest")]));
        assert_eq!(
            serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
            json!({"automatic":false,"models":[]})
        );
    }
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: stale explicit Pro sends a request/falls back, old targets
// enter classifier enums or execution, or qualifying future Pro stays banned.
#[tokio::test]
async fn it_pap_268_gemini_floor_dispatch_and_future_pro() {
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-4-argon"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply.clone(), bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-3.1-pro-preview".into(),
        "gemini-4.8-flash".into(),
        "gemini-4.5-flash-lite".into(),
        "gemini-4-argon".into(),
        "gemini-pro-latest".into(),
        "gemini-4-pro-image".into(),
    ]));
    assert_eq!(
        serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
        json!({"automatic":true,"models":[{"mode":"flash-lite","model":"gemini-4.5-flash-lite","efforts":["low","medium","high"]},{"mode":"flash","model":"gemini-4.8-flash","efforts":["low","medium","high"]},{"mode":"argon","model":"gemini-4-argon","efforts":["low","medium","high"]}]})
    );
    let before = bodies.lock().unwrap().len();
    let error = client
        .resolve_turn(request("pro"))
        .await
        .err()
        .expect("retired explicit Pro must be refused");
    assert!(matches!(error,LlmError::Unavailable(ref message) if message.contains("pro")));
    assert_eq!(
        bodies.lock().unwrap().len(),
        before,
        "no classifier or substitute execution for retired explicit Pro"
    );
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(
        &resolved,
        "automatic",
        "gemini-4-argon",
        Some("gemini-4.8-flash"),
        true,
    );
    {
        let capture = bodies.lock().unwrap();
        assert_eq!(capture.len(), before + 1);
        let classifier = &capture[before];
        assert_eq!(classifier["model"], "gemini-4.8-flash");
        assert_eq!(
            classifier["response_format"],
            json!({"type":"text","mime_type":"application/json","schema":{"type":"object","properties":{"selection":{"type":"string","enum":["gemini-4-argon","gemini-4.8-flash","gemini-4.5-flash-lite"]}},"required":["selection"],"additionalProperties":false}})
        );
        assert_eq!(classifier["tools"], json!([]));
        assert_eq!(classifier["store"], false);
        assert!(classifier.get("thinking").is_none());
        assert!(classifier.get("max_output_tokens").is_none());
    }
    resolved
        .client
        .chat_tools(
            vec![ToolMessage::User(
                "Execute the admitted Argon target".into(),
            )],
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        bodies.lock().unwrap().last().unwrap()["model"],
        "gemini-4-argon"
    );
    // Even a completed provider response selecting the excluded ID is rejected
    // after the one classified attempt, without ever dispatching execution.
    *reply.lock().unwrap() = response(r#"{"selection":"gemini-3.1-pro-preview"}"#);
    let before = bodies.lock().unwrap().len();
    assert!(client.resolve_turn(request("automatic")).await.is_err());
    assert_eq!(bodies.lock().unwrap().len(), before + 1);
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-2.5-flash-lite".into(),
        "gemini-3.4-flash".into(),
        "gemini-3.1-pro-preview".into(),
        "gemini-3-argon".into(),
    ]));
    assert_eq!(client.auto_policy_is_current(), Some(false));
    assert_eq!(
        serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
        json!({"automatic":false,"models":[]})
    );
    let before = bodies.lock().unwrap().len();
    for mode in ["automatic", "flash-lite", "flash", "pro", "argon"] {
        assert!(matches!(
            client.resolve_turn(request(mode)).await,
            Err(LlmError::Unavailable(_))
        ));
    }
    assert_eq!(
        bodies.lock().unwrap().len(),
        before,
        "an old-only catalogue cannot dispatch a classifier or execution"
    );
    for id in [
        "gemini-4.5-pro-preview-2026-10-14",
        "gemini-4.10-pro",
        "gemini-4-pro",
    ] {
        client.set_current_model_catalogue(&BTreeSet::from([
            "gemini-3.1-pro-preview".into(),
            id.into(),
        ]));
        assert_eq!(
            serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
            json!({"automatic":true,"models":[{"mode":"pro","model":id,"efforts":["low","medium","high"]}]})
        );
        for automatic in [false, true] {
            *reply.lock().unwrap() = response(&json!({"selection":id}).to_string());
            let before = bodies.lock().unwrap().len();
            let requested = if automatic { "automatic" } else { "pro" };
            let resolved = client
                .resolve_turn(request(requested))
                .await
                .unwrap()
                .unwrap();
            assert_resolved(&resolved, requested, id, automatic.then_some(id), automatic);
            assert_eq!(
                bodies.lock().unwrap().len(),
                before + usize::from(automatic)
            );
            if automatic {
                assert_eq!(bodies.lock().unwrap().last().unwrap()["model"], id);
                assert_eq!(
                    bodies
                        .lock()
                        .unwrap()
                        .last()
                        .unwrap()
                        .pointer("/response_format/schema/properties/selection/enum"),
                    Some(&json!([id]))
                );
            }
            resolved
                .client
                .chat_tools(
                    vec![ToolMessage::User("Execute the exact current Pro".into())],
                    &[],
                )
                .await
                .unwrap();
            assert_eq!(bodies.lock().unwrap().last().unwrap()["model"], id);
        }
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: capabilities invent efforts, known generations, unknown families or availability without a complete current snapshot.
#[tokio::test]
async fn ut_pap_651_gemini_auto_capabilities_and_admission() {
    let client = GeminiAutoClient::new("http://127.0.0.1:1".into(), "synthetic".into(), false);
    assert_eq!(client.name(), "gemini/automatic");
    assert!(client.supports_tools());
    assert_eq!(client.context_window(), None);
    assert_eq!(client.auto_policy_is_current(), Some(false));
    assert!(client.routed_capabilities().await.is_err());
    client.set_current_model_catalogue(&names());
    assert_eq!(
        serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
        json!({"automatic":true,"models":[{"mode":"flash-lite","model":"gemini-4.5-flash-lite","efforts":["low","medium","high"]},{"mode":"flash","model":"gemini-4.8-flash","efforts":["low","medium","high"]},{"mode":"pro","model":"gemini-4.5-pro-preview","efforts":["low","medium","high"]},{"mode":"argon","model":"gemini-4-argon","efforts":["low","medium","high"]}]})
    );
    for mode in ["unknown", "luna", "sonnet"] {
        assert!(client.resolve_turn(request(mode)).await.is_err());
    }
    // Issue #1543: a level needs an explicit family and the Gemini vocabulary.
    let mut overridden = request("automatic");
    overridden.selection.reasoning_effort = Some("high".into());
    assert!(client.resolve_turn(overridden).await.is_err());
    let mut overridden = request("argon");
    overridden.selection.reasoning_effort = Some("minimal".into());
    assert!(client.resolve_turn(overridden).await.is_err());
    client.set_current_model_catalogue(&BTreeSet::from(["gemini-9-flash-tts".into()]));
    assert_eq!(client.auto_policy_is_current(), Some(false));
    assert_eq!(
        serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
        json!({"automatic":false,"models":[]})
    );
    for mode in ["automatic", "argon", "pro", "flash", "flash-lite"] {
        assert!(client.resolve_turn(request(mode)).await.is_err());
    }
    client.set_current_model_catalogue(&BTreeSet::from(["gemini-4-argon".into()]));
    assert!(client.resolve_turn(request("flash")).await.is_err());
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".into(),
        "gemini-5-argon".into(),
    ]));
    assert_eq!(client.auto_policy_is_current(), Some(false));
    assert!(client.routed_capabilities().await.is_err());
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: incomplete/refused/tool output, JSON extras or duplicate/missing/retired selection resolve to an execution model.
#[test]
fn ut_pap_651_gemini_auto_strict_completed_selection() {
    let targets = BTreeMap::from([("argon".into(), "gemini-4-argon".into())]);
    assert_eq!(
        parse_selection(&response(r#"{"selection":"gemini-4-argon"}"#), &targets).unwrap(),
        "gemini-4-argon"
    );
    let mut completed_null = response(r#"{"selection":"gemini-4-argon"}"#);
    completed_null["error"] = Value::Null;
    assert_eq!(
        parse_selection(&completed_null, &targets).unwrap(),
        "gemini-4-argon"
    );
    let mut variants = vec![];
    for text in [
        "",
        "null",
        "[]",
        "42",
        r#"{}"#,
        r#"{"selection":null}"#,
        r#"{"selection":42}"#,
        r#"{"selection":"gemini-3-argon"}"#,
        r#"{"selection":"gpt-6-sol"}"#,
        r#"{"selection":"gemini-4-argon","extra":true}"#,
        r#"{"selection":"gemini-4-argon","selection":"gemini-4-argon"}"#,
        "```json\n{\"selection\":\"gemini-4-argon\"}\n```",
    ] {
        variants.push(response(text));
    }
    for status in [
        json!(null),
        json!("failed"),
        json!("incomplete"),
        json!("in_progress"),
        json!("refused"),
        json!(42),
    ] {
        let mut v = response(r#"{"selection":"gemini-4-argon"}"#);
        v["status"] = status;
        variants.push(v);
    }
    let mut missing = response(r#"{"selection":"gemini-4-argon"}"#);
    missing.as_object_mut().unwrap().remove("status");
    variants.push(missing);
    for steps in [
        json!([]),
        json!(null),
        json!([{"type":"function_call","name":"select","arguments":{"selection":"gemini-4-argon"}}]),
        json!([{"type":"model_output","content":[{"type":"refusal","text":"No"}]}]),
        json!([{"type":"model_output","content":[]}]),
        json!([{"type":"model_output","content":[{"type":"image","text":"{\"selection\":\"gemini-4-argon\"}"}]}]),
        json!([{"type":"model_output","content":[{"type":"text","text":42}]}]),
    ] {
        let mut v = response("");
        v["steps"] = steps;
        variants.push(v);
    }
    let mut errored = response(r#"{"selection":"gemini-4-argon"}"#);
    errored["error"] = json!({"message":"refused"});
    variants.push(errored);
    for value in variants {
        assert!(parse_selection(&value, &targets).is_err(), "{value}");
    }
}

async fn fixture(
    reply: Arc<Mutex<Value>>,
    bodies: Arc<Mutex<Vec<Value>>>,
) -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().route(
        "/v1beta/interactions",
        axum::routing::post(
            move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
                let reply = reply.clone();
                let bodies = bodies.clone();
                async move {
                    assert_eq!(headers["x-goog-api-key"], "synthetic");
                    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
                    // COUNTEREXAMPLE: the classifier or the routed execution
                    // leaves Google's short default server deadline in place.
                    assert_eq!(headers["x-server-timeout"], "7200");
                    bodies.lock().unwrap().push(body.clone());
                    axum::Json(if body.get("response_format").is_some() {
                        reply.lock().unwrap().clone()
                    } else {
                        response("Executed exact fixed Gemini target")
                    })
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (
        base,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}
fn assert_resolved(
    resolved: &ResolvedTurn,
    mode: &str,
    selected: &str,
    router: Option<&str>,
    context: bool,
) {
    assert_eq!(serde_json::to_value(&resolved.route).unwrap(),json!({"provider":"gemini","policy":"papyrus-gemini-auto-v1","mode":mode,"selected_model":selected,"reasoning_effort":"provider-default","insight_used":context,}).as_object().map(|base| {let mut value=base.clone();if let Some(router)=router{value.insert("router_model".into(),json!(router));}Value::Object(value)}).unwrap());
    assert_eq!(resolved.client.name(), format!("gemini/{selected}"));
    assert_eq!(resolved.client.context_window(), None);
    assert_eq!(resolved.router_usage, router.and(expected_usage()));
    assert!(!resolved.compaction_called);
    assert_eq!(resolved.compaction_usage, None);
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: any branch loses route fields/cost, explicit mode classifies, classifier inherits search/thinking/caps, or execution substitutes an ID.
#[tokio::test]
async fn it_pap_268_gemini_auto_native_branch_matrix() {
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-4-argon"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply.clone(), bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    client.set_current_model_catalogue(&names());
    for mode in FAMILIES {
        let selected = client.targets().unwrap()[mode].clone();
        for automatic in [true, false] {
            *reply.lock().unwrap() = response(&json!({"selection":selected}).to_string());
            let before = bodies.lock().unwrap().len();
            let requested = if automatic { "automatic" } else { mode };
            let route_request = request(requested);
            let resolved = client.resolve_turn(route_request).await.unwrap().unwrap();
            assert_resolved(
                &resolved,
                requested,
                &selected,
                automatic.then_some("gemini-4.8-flash"),
                automatic,
            );
            let classifier = bodies.lock().unwrap().get(before).cloned();
            assert_eq!(
                bodies.lock().unwrap().len() - before,
                usize::from(automatic)
            );
            if let Some(body) = classifier {
                assert_eq!(body["model"], "gemini-4.8-flash");
                assert_eq!(body["store"], false);
                assert_eq!(body["tools"], json!([]));
                assert_eq!(
                    body["response_format"],
                    json!({"type":"text","mime_type":"application/json","schema":{"type":"object","properties":{"selection":{"type":"string","enum":client.targets().unwrap().values().collect::<Vec<_>>()}},"required":["selection"],"additionalProperties":false}})
                );
                assert!(body.get("generation_config").is_none());
                assert!(body.get("max_output_tokens").is_none());
                assert!(body.get("max_tokens").is_none());
                assert!(body.get("thinking").is_none());
                assert!(body.get("previous_interaction_id").is_none());
                assert!(body.to_string().contains("exact document context"));
                assert!(body.to_string().contains("source inventory"));
                assert!(body.to_string().contains("read_document"));
                assert!(!body.to_string().contains("current insight"));
            }
            let step = resolved
                .client
                .chat_tools(
                    vec![ToolMessage::User("Exact native execution".into())],
                    &[],
                )
                .await
                .unwrap();
            assert!(
                matches!(step.response,ToolChatResponse::Message(ref text) if text=="Executed exact fixed Gemini target")
            );
            assert_eq!(step.usage, expected_usage());
            let body = bodies.lock().unwrap().last().cloned().unwrap();
            assert_eq!(body["model"], selected);
            // DET-PAP-012 (issue #1619): a non-streamed step runs as background
            // work, stored only until its result is read.
            assert_eq!(body["background"], true);
            assert_eq!(body["store"], true);
            assert!(body.get("response_format").is_none());
            assert!(body.get("generation_config").is_none());
            // CONFORMANCE: REQ-PAP-024 / IT-PAP-268
            // CONFORMANCE: REQ-PAP-354 / IT-PAP-268
            // COUNTEREXAMPLE: a routed family loses file bytes/type/correlation,
            // changes the exact target or tools, or inherits classifier/default caps.
            for mime_type in ["application/pdf", "image/png", "image/jpeg", "image/webp"] {
                let parameters = json!({"type":"object","properties":{"source_id":{"type":"string"},"path":{"type":"string"}},"required":["source_id","path"]});
                let tools = vec![ToolSpec {
                    name: "upload_file".into(),
                    description: "Deliver only the approved attached source".into(),
                    parameters: parameters.clone(),
                }];
                let arguments = json!({"source_id":"approved-source","path":"original-file"});
                let before = bodies.lock().unwrap().len();
                let step = resolved
                    .client
                    .chat_tools(
                        vec![
                            ToolMessage::System("Keep the attachment boundary".into()),
                            ToolMessage::User("Read my approved source".into()),
                            ToolMessage::AssistantToolCalls(vec![ToolCall {
                                id: "approved-upload".into(),
                                name: "upload_file".into(),
                                arguments: arguments.clone(),
                                meta: None,
                            }]),
                            ToolMessage::FileResult {
                                call_id: "approved-upload".into(),
                                name: "upload_file".into(),
                                content: "approved original bytes".into(),
                                file: crate::llm::FileInput {
                                    name: "original-file".into(),
                                    mime_type: mime_type.into(),
                                    bytes: Arc::new(vec![0, 4, 255, 11]),
                                    page_range: None,
                                },
                            },
                        ],
                        &tools,
                    )
                    .await
                    .unwrap();
                assert!(
                    matches!(step.response,ToolChatResponse::Message(ref text) if text=="Executed exact fixed Gemini target")
                );
                assert_eq!(step.usage, expected_usage());
                assert_eq!(bodies.lock().unwrap().len(), before + 1);
                assert_eq!(
                    bodies.lock().unwrap()[before],
                    json!({
                        "model": selected,
                        "background": true,
                        "store": true,
                        "system_instruction": "Keep the attachment boundary",
                        "tools": [{"type":"function","name":"upload_file","description":"Deliver only the approved attached source","parameters":parameters}],
                        "input": [
                            {"type":"user_input","content":[{"type":"text","text":"Read my approved source"}]},
                            {"type":"function_call","id":"approved-upload","name":"upload_file","arguments":arguments},
                            {"type":"function_result","call_id":"approved-upload","name":"upload_file","result":"approved original bytes"},
                            {"type":"user_input","content":[{"type":if mime_type=="application/pdf" {"document"} else {"image"},"mime_type":mime_type,"data":"AAT/Cw=="}]},
                        ],
                    })
                );
            }
        }
    }
    // Issue #1637 / #1914 / #2393: the fixture has no Neon, Helium, or Hydrogen, so
    // walk the guided fallback order starting from Flash.
    let guided_start = CLASSIFIERS
        .iter()
        .position(|mode| *mode == "flash")
        .unwrap();
    for omitted in guided_start..CLASSIFIERS.len() {
        let present = CLASSIFIERS[omitted..]
            .iter()
            .map(|mode| client.targets().unwrap()[*mode].clone())
            .collect();
        client.set_current_model_catalogue(&present);
        let targets = client.targets().unwrap();
        let selected = targets.values().next().unwrap();
        *reply.lock().unwrap() = response(&json!({"selection":selected}).to_string());
        let resolved = client
            .resolve_turn(request("automatic"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            resolved.route.router_model.as_deref(),
            Some(targets[CLASSIFIERS[omitted]].as_str())
        );
        client.set_current_model_catalogue(&names());
    }
    // CONFORMANCE: REQ-PAP-354 / IT-PAP-268
    // COUNTEREXAMPLE: Automatic claims orientation when neither input exists,
    // or loses the actual sole supplied context while resolving a valid target.
    for (document, insight) in [(false, false), (true, false), (false, true)] {
        *reply.lock().unwrap() = response(r#"{"selection":"gemini-4-argon"}"#);
        let mut route_request = request("automatic");
        if !document {
            route_request.document_context = None;
        }
        if !insight {
            route_request.insight = None;
        }
        let before = bodies.lock().unwrap().len();
        let resolved = client.resolve_turn(route_request).await.unwrap().unwrap();
        assert_resolved(
            &resolved,
            "automatic",
            "gemini-4-argon",
            Some("gemini-4.8-flash"),
            document || insight,
        );
        assert_eq!(bodies.lock().unwrap().len(), before + 1);
        let body = bodies.lock().unwrap()[before].clone();
        let text = body["input"][0]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(if document {
            "Document context:\nexact document context\n"
        } else if insight {
            "Document context:\ncurrent insight\n"
        } else {
            "Document context:\n(no document context supplied)\n"
        }));
    }
    for value in [
        response("{}"),
        json!({"status":"incomplete","steps":[{"type":"model_output","content":[{"type":"text","text":"{\"selection\":\"gemini-4-argon\"}"}]}],"usage":{"total_input_tokens":17,"total_output_tokens":3,"total_tokens":20,"total_cached_tokens":2}}),
    ] {
        *reply.lock().unwrap() = value;
        let before = bodies.lock().unwrap().len();
        let error = client
            .resolve_turn(request("automatic"))
            .await
            .err()
            .unwrap();
        assert_eq!(error.accounted_usage(), expected_usage().as_ref());
        assert_eq!(bodies.lock().unwrap().len(), before + 1);
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: a refresh between classifier dispatch and reply changes the admitted target or lets a subsequent turn revive the predecessor.
#[tokio::test]
async fn it_pap_268_gemini_auto_turn_snapshot_and_cleanup() {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let capture = Arc::new(Mutex::new(vec![]));
    let app = axum::Router::new().route(
        "/v1beta/interactions",
        axum::routing::post({
            let started = started.clone();
            let release = release.clone();
            let capture = capture.clone();
            move |axum::Json(body): axum::Json<Value>| {
                let started = started.clone();
                let release = release.clone();
                let capture = capture.clone();
                async move {
                    capture.lock().unwrap().push(body.clone());
                    if body.get("response_format").is_some() {
                        started.notify_one();
                        release.notified().await;
                        axum::Json(response(r#"{"selection":"gemini-4-argon"}"#))
                    } else {
                        axum::Json(response("Done"))
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Arc::new(GeminiAutoClient::new(
        base.clone(),
        "synthetic".into(),
        false,
    ));
    client.set_current_model_catalogue(&names());
    let pending = tokio::spawn({
        let client = client.clone();
        async move { client.resolve_turn(request("automatic")).await }
    });
    started.notified().await;
    client.set_current_model_catalogue(&BTreeSet::from(["gemini-5-argon".into()]));
    release.notify_one();
    let resolved = pending.await.unwrap().unwrap().unwrap();
    assert_resolved(
        &resolved,
        "automatic",
        "gemini-4-argon",
        Some("gemini-4.8-flash"),
        true,
    );
    resolved
        .client
        .chat_tools(vec![ToolMessage::User("Pinned execution".into())], &[])
        .await
        .unwrap();
    assert_eq!(
        capture.lock().unwrap().last().unwrap()["model"],
        "gemini-4-argon"
    );
    let next = client
        .resolve_turn(request("argon"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(&next, "argon", "gemini-5-argon", None, false);
    let native = GeminiClient::new(base, "unused".into(), "synthetic".into(), false, None);
    assert_eq!(
        client.persistent_context_identity(),
        native.persistent_context_identity()
    );
    let temp = tempfile::tempdir().unwrap();
    let absent = temp.path().join("absent.json");
    assert!(client.resume_saved_context(&absent).await.is_ok());
    assert!(client.release_saved_context(&absent).await.is_ok());
    assert!(client
        .acquire_conversation_lease(crate::llm::ConversationScope {
            profile_dir: temp.path(),
            document_id: "test"
        })
        .await
        .is_none());
    let chained = GeminiAutoClient::new("http://127.0.0.1:1".into(), "synthetic".into(), false)
        .with_chaining(true);
    assert!(chained
        .acquire_conversation_lease(crate::llm::ConversationScope {
            profile_dir: temp.path(),
            document_id: "test"
        })
        .await
        .is_some());
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: dispatched classifier failures erase stated usage, malformed JSON is unaccounted, or a fixed execution failure silently selects another model.
#[tokio::test]
async fn it_pap_268_gemini_auto_dispatched_failure_accounting() {
    let replies = Arc::new(Mutex::new((
        axum::http::StatusCode::OK,
        response("{}").to_string(),
    )));
    let captured = Arc::new(Mutex::new(vec![]));
    let app = axum::Router::new().route(
        "/v1beta/interactions",
        axum::routing::post({
            let replies = replies.clone();
            let captured = captured.clone();
            move |axum::Json(body): axum::Json<Value>| {
                let replies = replies.clone();
                let captured = captured.clone();
                async move {
                    captured.lock().unwrap().push(body);
                    let (status, text) = replies.lock().unwrap().clone();
                    (status, [("Content-Type", "application/json")], text)
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    client.set_current_model_catalogue(&names());
    for(status,body,usage)in[(axum::http::StatusCode::OK,response("{}").to_string(),expected_usage()),(axum::http::StatusCode::OK,"malformed JSON".into(),None),(axum::http::StatusCode::TOO_MANY_REQUESTS,json!({"error":{"message":"rate limited"},"usage":{"total_input_tokens":17,"total_output_tokens":3,"total_tokens":20,"total_cached_tokens":2}}).to_string(),expected_usage()),(axum::http::StatusCode::INTERNAL_SERVER_ERROR,json!({"error":{"message":"provider unavailable"}}).to_string(),None)] {
        *replies.lock().unwrap()=(status,body);let before=captured.lock().unwrap().len();let error=client.resolve_turn(request("automatic")).await.err().unwrap();assert!(matches!(error.inner(),LlmError::Accounted(..)));assert_eq!(error.accounted_usage(),usage.as_ref());assert_eq!(captured.lock().unwrap().len(),before+1);
    }
    let before = captured.lock().unwrap().len();
    let selected = client
        .resolve_turn(request("argon"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(captured.lock().unwrap().len(), before);
    assert!(selected
        .client
        .chat_tools(vec![ToolMessage::User("execution fault".into())], &[])
        .await
        .is_err());
    assert_eq!(captured.lock().unwrap().len(), before + 1);
    assert_eq!(
        captured.lock().unwrap().last().unwrap()["model"],
        "gemini-4-argon"
    );
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / IT-PAP-268
// COUNTEREXAMPLE: Auto's virtual model name prevents cleanup of an existing concrete-model journal or forgets an owned interaction.
#[tokio::test]
async fn it_pap_268_gemini_auto_concrete_journal_cleanup() {
    let deleted = Arc::new(Mutex::new(vec![]));
    let app = axum::Router::new().route(
        "/v1beta/interactions/{id}",
        axum::routing::delete({
            let deleted = deleted.clone();
            move |axum::extract::Path(id): axum::extract::Path<String>,
                  headers: axum::http::HeaderMap| {
                let deleted = deleted.clone();
                async move {
                    assert_eq!(headers["x-goog-api-key"], "synthetic");
                    deleted.lock().unwrap().push(id);
                    axum::http::StatusCode::NO_CONTENT
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = GeminiAutoClient::new(base.clone(), "synthetic".into(), false);
    let temp = tempfile::tempdir().unwrap();
    let journal = temp.path().join("concrete.json");
    let saved = json!({"version":2,"endpoint":base,"account":crate::ledger::content_hash(b"synthetic"),"model":"gemini-4.8-flash","history_digest":"digest","head":"completed","owned":["completed"],"cleanup":["stopped"],"in_flight":false,"uncertain":false});
    std::fs::write(&journal, serde_json::to_vec(&saved).unwrap()).unwrap();
    client.resume_saved_context(&journal).await.unwrap();
    assert_eq!(*deleted.lock().unwrap(), vec!["stopped"]);
    let resumed: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
    assert_eq!(resumed["owned"], json!(["completed"]));
    assert_eq!(resumed["cleanup"], json!([]));
    assert_eq!(resumed["model"], "gemini-4.8-flash");
    client.release_saved_context(&journal).await.unwrap();
    assert_eq!(*deleted.lock().unwrap(), vec!["stopped", "completed"]);
    assert!(!journal.exists());
    server.abort();
}

#[tokio::test]
async fn ut_pap_864_gemini_auto_search_off_reaches_every_routed_model() {
    // CONFORMANCE: REQ-PAP-025 / UT-PAP-864
    // COUNTEREXAMPLE: a model Gemini Auto routes to still declares Google
    // Search after the turn switched web search off.
    use crate::llm::web_search::{declares, recording_endpoint};
    let message = || vec![ToolMessage::User("hi".into())];
    let (url, on) = recording_endpoint().await;
    let auto = GeminiAutoClient::new(url, "key".into(), true);
    let _ = auto
        .execution("gemini-4.8-flash")
        .chat_tools(message(), &[])
        .await;
    assert!(declares(&on, |t| t["type"] == "google_search"));

    let (url, off) = recording_endpoint().await;
    let auto = GeminiAutoClient::new(url, "key".into(), true).search_off();
    for model in names() {
        let _ = auto.execution(&model).chat_tools(message(), &[]).await;
    }
    assert_eq!(off.lock().unwrap().len(), names().len());
    assert!(!declares(&off, |t| t["type"] == "google_search"));
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-923
// COUNTEREXAMPLE: Gemini 4 Carbon is missing from the route picker, an explicit Carbon turn
// classifies or substitutes another model, or a vanished Carbon dispatches anything.
#[tokio::test]
async fn ut_pap_923_gemini_auto_routes_every_current_family() {
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-4-carbon"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply.clone(), bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    let snapshot = BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4-carbon".into(),
        "gemini-4.8-flash".into(),
        "gemini-4.5-flash-lite".into(),
        "gemini-4.8-flash-tts".into(),
    ]);
    client.set_current_model_catalogue(&snapshot);
    // (1) Guided families first, then the published newcomer; specialists stay out.
    assert_eq!(client.auto_policy_is_current(), Some(true));
    assert_eq!(
        serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
        json!({"automatic":true,"models":[
            {"mode":"flash-lite","model":"gemini-4.5-flash-lite","efforts":["low","medium","high"]},
            {"mode":"flash","model":"gemini-4.8-flash","efforts":["low","medium","high"]},
            {"mode":"argon","model":"gemini-4-argon","efforts":["low","medium","high"]},
            {"mode":"carbon","model":"gemini-4-carbon","efforts":["low","medium","high"]}]})
    );
    // (2) An explicit Carbon turn pins Carbon with no classifier call.
    let resolved = client
        .resolve_turn(request("carbon"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(&resolved, "carbon", "gemini-4-carbon", None, false);
    assert!(bodies.lock().unwrap().is_empty());
    // (3) Automatic: the Flash classifier sees all four ids and names Carbon as unguided.
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(
        &resolved,
        "automatic",
        "gemini-4-carbon",
        Some("gemini-4.8-flash"),
        true,
    );
    let body = bodies.lock().unwrap()[0].clone();
    assert_eq!(body["model"], "gemini-4.8-flash");
    assert_eq!(
        body["response_format"]["schema"]["properties"]["selection"]["enum"],
        json!([
            "gemini-4-argon",
            "gemini-4-carbon",
            "gemini-4.8-flash",
            "gemini-4.5-flash-lite"
        ])
    );
    assert!(body
        .to_string()
        .contains("Also available, without Papyrus guidance: Carbon."));
    // (4) Carbon disappears: the explicit request fails honestly with no provider call.
    let calls = bodies.lock().unwrap().len();
    client.set_current_model_catalogue(&names());
    let Err(error) = client.resolve_turn(request("carbon")).await else {
        panic!("a vanished family must not resolve");
    };
    assert!(matches!(error, LlmError::Unavailable(_)), "{error:?}");
    assert_eq!(bodies.lock().unwrap().len(), calls);
    // Only guided families: no unguided note.
    assert_eq!(unguided_note(&client.targets().unwrap()), "");
    for mode in ["Carbon!", "", "carbon-", "4-carbon"] {
        assert!(!well_formed_mode(mode), "{mode}");
    }
    for mode in ["automatic", "carbon", "flash-lite", "nova-max"] {
        assert!(well_formed_mode(mode), "{mode}");
    }
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-944
// COUNTEREXAMPLE: a Gemini family publishes no thinking levels, the chosen level
// is missing from the request to Google or from the route, Automatic accepts a
// level, or `minimal` reaches the provider.
#[tokio::test]
async fn ut_pap_944_gemini_family_thinking_level() {
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-4.8-flash"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply, bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4.8-flash".into(),
        "gemini-4.5-flash-lite".into(),
    ]));
    // (1) Every family offers exactly Low, Medium and High.
    let capabilities = client.routed_capabilities().await.unwrap().unwrap();
    assert_eq!(capabilities.models.len(), 3);
    for model in &capabilities.models {
        assert_eq!(model.efforts, ["low", "medium", "high"], "{}", model.mode);
    }
    let message = || vec![ToolMessage::User("hi".into())];
    // (2) An explicit level reaches the route and the execution body.
    for level in ["low", "medium", "high"] {
        let mut turn = request("flash");
        turn.selection.reasoning_effort = Some(level.into());
        let resolved = client.resolve_turn(turn).await.unwrap().unwrap();
        let route = serde_json::to_value(&resolved.route).unwrap();
        assert_eq!(route["reasoning_effort"], level);
        assert_eq!(route["selected_model"], "gemini-4.8-flash");
        assert!(route.get("router_model").is_none());
        let before = bodies.lock().unwrap().len();
        resolved.client.chat_tools(message(), &[]).await.unwrap();
        let sent = bodies.lock().unwrap()[before..].to_vec();
        assert_eq!(sent.len(), 1, "one execution call, no classifier");
        assert_eq!(sent[0]["model"], "gemini-4.8-flash");
        assert_eq!(
            sent[0]["generation_config"],
            json!({"thinking_level":level,"thinking_summaries":"auto"})
        );
    }
    // (3) Without a level: provider default, no generation_config.
    let resolved = client
        .resolve_turn(request("flash"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(&resolved, "flash", "gemini-4.8-flash", None, false);
    let before = bodies.lock().unwrap().len();
    resolved.client.chat_tools(message(), &[]).await.unwrap();
    assert!(bodies.lock().unwrap()[before]
        .get("generation_config")
        .is_none());
    // (4) Automatic with a level, or an unknown level, is refused before any call.
    let before = bodies.lock().unwrap().len();
    for (mode, level) in [
        ("automatic", "high"),
        ("flash", "minimal"),
        ("argon", "max"),
    ] {
        let mut turn = request(mode);
        turn.selection.reasoning_effort = Some(level.into());
        assert!(client.resolve_turn(turn).await.is_err(), "{mode}/{level}");
    }
    assert_eq!(bodies.lock().unwrap().len(), before);
    // The classifier never carries a level.
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.route.reasoning_effort, "provider-default");
    let classifier = bodies.lock().unwrap().last().unwrap().clone();
    assert!(classifier.get("response_format").is_some());
    assert!(classifier.get("generation_config").is_none());
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-991
// COUNTEREXAMPLE: `gemini-3.8-flash` is offered or classifies an automatic
// turn, or the classifier runs on Hydrogen or without `thinking_level: "high"`
// while Neon is offered.
#[tokio::test]
async fn ut_pap_991_gemini_4_floor_and_hydrogen_classifier() {
    // (1) The one admission rule admits Gemini 4 and newer only.
    for below in [
        "gemini-3.8-flash",
        "gemini-3.10-pro",
        "gemini-3.5-flash-lite",
    ] {
        assert_eq!(family(below), None, "{below}");
    }
    for (id, mode) in [
        ("gemini-4-hydrogen", "hydrogen"),
        ("gemini-4-argon", "argon"),
        ("gemini-4-carbon", "carbon"),
        ("gemini-4-neon", "neon"),
        ("gemini-4.1-flash", "flash"),
    ] {
        assert_eq!(family(id).as_deref(), Some(mode), "{id}");
    }
    // (2) A concrete Gemini 3 declaration is refused with the stated reason.
    let concrete = |model: &str| crate::config::LlmConfig {
        provider: "gemini".into(),
        model: model.into(),
        url: "http://127.0.0.1:9".into(),
        inference_geo: None,
        api_key_env: None,
        api_key: Some("synthetic".into()),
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
    };
    assert_eq!(
        crate::llm::client_from_config(&concrete("gemini-3.8-flash"))
            .err()
            .unwrap(),
        crate::config::GEMINI_AUTHORING_MINIMUM_ERROR
    );
    assert_eq!(
        crate::config::GEMINI_AUTHORING_MINIMUM_ERROR,
        "Gemini authoring models require Gemini 4 or newer."
    );
    assert!(crate::llm::client_from_config(&concrete("gemini-4-hydrogen")).is_ok());
    // (3) Google's live 2026-11-19 authoring catalogue routes Gemini 4 only.
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-4-argon"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply.clone(), bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    let live = BTreeSet::from([
        "gemini-3.5-flash".to_owned(),
        "gemini-3.5-flash-lite".into(),
        "gemini-3.8-flash".into(),
        "gemini-3.1-pro-preview".into(),
        "gemini-4-argon".into(),
        "gemini-4-carbon".into(),
        "gemini-4-hydrogen".into(),
        "gemini-4-neon".into(),
    ]);
    client.set_current_model_catalogue(&live);
    let families = ["argon", "carbon", "hydrogen", "neon"];
    assert_eq!(
        serde_json::to_value(client.routed_capabilities().await.unwrap()).unwrap(),
        json!({"automatic":true,"models":families.iter().map(|mode| json!({
            "mode":mode,"model":format!("gemini-4-{mode}"),"efforts":["low","medium","high"]
        })).collect::<Vec<_>>()})
    );
    // (4) Neon at high thinking decides; the classifier hears only about families on offer.
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(
        &resolved,
        "automatic",
        "gemini-4-argon",
        Some("gemini-4-neon"),
        true,
    );
    assert_eq!(bodies.lock().unwrap().len(), 1, "one classifier call");
    let classifier = bodies.lock().unwrap()[0].clone();
    assert_eq!(classifier["model"], "gemini-4-neon");
    assert_eq!(
        classifier["generation_config"],
        json!({"thinking_level": "high", "thinking_summaries": "auto"})
    );
    assert_eq!(
        classifier["response_format"]["schema"]["properties"]["selection"]["enum"],
        json!([
            "gemini-4-argon",
            "gemini-4-carbon",
            "gemini-4-hydrogen",
            "gemini-4-neon"
        ])
    );
    let system = classifier.to_string();
    assert!(system.contains("Argon exceptional difficulty"), "{system}");
    assert!(
        system.contains("Also available, without Papyrus guidance: Carbon, Hydrogen, Neon."),
        "{system}"
    );
    for absent in ["Flash Lite suits", "Flash ordinary", "Pro complex"] {
        assert!(!system.contains(absent), "{absent} in {system}");
    }
    // (5) Without Neon, Hydrogen decides with provider-default thinking.
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4-carbon".into(),
        "gemini-4-hydrogen".into(),
    ]));
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved.route.router_model.as_deref(),
        Some("gemini-4-hydrogen")
    );
    let fallback_hydrogen = bodies.lock().unwrap()[1].clone();
    assert_eq!(fallback_hydrogen["model"], "gemini-4-hydrogen");
    assert!(fallback_hydrogen.get("generation_config").is_none());
    // (6) Without Neon or Hydrogen, the next present preference decides.
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4-carbon".into(),
    ]));
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved.route.router_model.as_deref(),
        Some("gemini-4-argon")
    );
    let fallback_argon = bodies.lock().unwrap()[2].clone();
    assert!(fallback_argon.get("generation_config").is_none());
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-1130
// COUNTEREXAMPLE: Neon is present in the eligible Gemini 4 snapshot yet the classifier runs on Hydrogen or omits thinking_level high.
#[tokio::test]
async fn ut_pap_1130_gemini_neon_high_classifier() {
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-4-argon"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply.clone(), bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4-carbon".into(),
        "gemini-4-hydrogen".into(),
        "gemini-4-neon".into(),
    ]));
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved.route.router_model.as_deref(),
        Some("gemini-4-neon")
    );
    let neon_body = bodies.lock().unwrap()[0].clone();
    assert_eq!(neon_body["model"], "gemini-4-neon");
    assert_eq!(
        neon_body["generation_config"],
        json!({"thinking_level": "high", "thinking_summaries": "auto"})
    );

    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4-carbon".into(),
        "gemini-4-hydrogen".into(),
    ]));
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved.route.router_model.as_deref(),
        Some("gemini-4-hydrogen")
    );
    let hydrogen_body = bodies.lock().unwrap()[1].clone();
    assert_eq!(hydrogen_body["model"], "gemini-4-hydrogen");
    assert!(hydrogen_body.get("generation_config").is_none());

    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-argon".to_owned(),
        "gemini-4-carbon".into(),
    ]));
    let resolved = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved.route.router_model.as_deref(),
        Some("gemini-4-argon")
    );
    let argon_body = bodies.lock().unwrap()[2].clone();
    assert_eq!(argon_body["model"], "gemini-4-argon");
    assert!(argon_body.get("generation_config").is_none());
    server.abort();
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-1266
// COUNTEREXAMPLE: `gemini-helium` is absent from Gemini Auto capabilities, fails
// explicit `gemini_mode: "helium"` routing, or automatic mode picks `gemini-4-hydrogen`
// ahead of `gemini-helium`.
#[tokio::test]
async fn ut_pap_1266_gemini_auto_helium_route_and_classifier() {
    let reply = Arc::new(Mutex::new(response(r#"{"selection":"gemini-helium"}"#)));
    let bodies = Arc::new(Mutex::new(vec![]));
    let (base, server) = fixture(reply.clone(), bodies.clone()).await;
    let client = GeminiAutoClient::new(base, "synthetic".into(), false);

    // 1. With Neon + Helium + Hydrogen present, Helium is advertised and Neon decides at high.
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-hydrogen".to_owned(),
        "gemini-helium".into(),
        "gemini-neon".into(),
    ]));
    let caps = client.routed_capabilities().await.unwrap().unwrap();
    assert!(caps
        .models
        .iter()
        .any(|m| m.mode == "helium" && m.model == "gemini-helium"));

    let explicit = client
        .resolve_turn(request("helium"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(&explicit, "helium", "gemini-helium", None, false);

    let auto_neon = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(
        &auto_neon,
        "automatic",
        "gemini-helium",
        Some("gemini-neon"),
        true,
    );
    assert_eq!(
        bodies.lock().unwrap()[0]["generation_config"],
        json!({"thinking_level": "high", "thinking_summaries": "auto"})
    );

    // 2. Without Neon, Helium decides ahead of Hydrogen at provider-default thinking.
    client.set_current_model_catalogue(&BTreeSet::from([
        "gemini-4-hydrogen".to_owned(),
        "gemini-helium".into(),
    ]));
    let auto_helium = client
        .resolve_turn(request("automatic"))
        .await
        .unwrap()
        .unwrap();
    assert_resolved(
        &auto_helium,
        "automatic",
        "gemini-helium",
        Some("gemini-helium"),
        true,
    );
    let helium_body = bodies.lock().unwrap()[1].clone();
    assert_eq!(helium_body["model"], "gemini-helium");
    assert!(helium_body.get("generation_config").is_none());

    server.abort();
}
