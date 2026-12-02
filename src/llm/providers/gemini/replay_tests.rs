use super::*;

#[test]
fn ut_pap_027_signed_builtin_deltas_survive_every_tool_continuation() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
    // COUNTEREXAMPLE: search signatures/results disappear before any new or existing tool's replay.
    let mut catalogue = crate::authoring::tool_specs();
    catalogue.extend(crate::authoring::compose_tool_specs(true));
    catalogue.push(crate::style_workspace::content_tools::edit_spec());
    catalogue.extend(crate::authoring::helper_tool_specs());
    catalogue.extend(crate::authoring::model_tools::website_tool_specs());
    catalogue.push(crate::authoring::upload_tool_spec(
        &["image/png".into()],
        false,
    ));
    catalogue.push(crate::authoring::view_image_tool_spec(false));
    catalogue.push(ToolSpec {
        name: "mcp__fixture__new_tool".into(),
        description: "MCP route".into(),
        parameters: json!({"type":"object"}),
    });
    for tool in crate::authoring::unique_tool_specs(catalogue) {
        for kind in [
            "google_search",
            "code_execution",
            "url_context",
            "future_builtin",
        ] {
            let mut assembler = StreamAssembler::default();
            let call_type = format!("{kind}_call");
            let result_type = format!("{kind}_result");
            let events = [
                json!({"event_type":"step.start","index":0,"step":{"type":call_type,"id":"server-call","signature":""}}),
                json!({"event_type":"step.delta","index":0,"delta":{"type":call_type,"signature":"opaque-call","arguments":{"queries":["distinctive-query"],"limit":7}}}),
                json!({"event_type":"step.stop","index":0}),
                json!({"event_type":"step.start","index":1,"step":{"type":result_type,"call_id":"server-call","signature":""}}),
                json!({"event_type":"step.delta","index":1,"delta":{"type":result_type,"signature":"opaque-result","result":[{"title":"Source","url":"https://example.org/source","rank":3}],"is_error":true}}),
                json!({"event_type":"step.delta","index":1,"delta":{"type":result_type,"is_error":false,"empty":[]}}),
                json!({"event_type":"step.stop","index":1}),
                json!({"event_type":"step.start","index":2,"step":{"type":"thought"}}),
                json!({"event_type":"step.delta","index":2,"delta":{"type":"thought_signature","signature":"opaque-thought"}}),
                json!({"event_type":"step.stop","index":2}),
                json!({"event_type":"step.start","index":3,"step":{"type":"function_call","id":"client-call","name":tool.name,"arguments":{},"signature":"opaque-client"}}),
                json!({"event_type":"step.delta","index":3,"delta":{"type":"arguments_delta","arguments":"{\"sentinel\":17}"}}),
                json!({"event_type":"step.stop","index":3}),
                json!({"event_type":"interaction.completed","interaction":{"status":"requires_action"}}),
            ];
            for event in events {
                assert_eq!(
                    assembler.apply(&event).unwrap(),
                    None,
                    "private delta displayed"
                );
                if event["delta"]["is_error"] == true {
                    assert_eq!(
                        assembler.steps[1]["is_error"], true,
                        "true result flag retained before the explicit false update"
                    );
                }
            }
            let (value, _) = assembler.finish();
            let ToolChatResponse::Calls(calls) = parse_interaction_response(&value).unwrap() else {
                panic!("missing call")
            };
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].id, "client-call");
            assert_eq!(calls[0].name, tool.name);
            assert_eq!(calls[0].arguments["sentinel"], 17);
            let (_, replay) = build_input(&[
                ToolMessage::AssistantToolCalls(calls),
                ToolMessage::ToolResult {
                    call_id: "client-call".into(),
                    name: tool.name.clone(),
                    content: "error: corrective tool result".into(),
                },
            ]);
            assert_eq!(replay.len(), 5);
            assert_eq!(replay[0]["type"], call_type);
            assert_eq!(replay[0]["id"], "server-call");
            assert_eq!(
                replay[0]["signature"], "opaque-call",
                "{} lost {kind} signature",
                tool.name
            );
            assert_eq!(
                replay[0]["arguments"]["queries"],
                json!(["distinctive-query"])
            );
            assert_eq!(replay[0]["arguments"]["limit"], 7);
            assert_eq!(replay[1]["type"], result_type);
            assert_eq!(replay[1]["call_id"], "server-call");
            assert_eq!(replay[1]["signature"], "opaque-result");
            assert_eq!(replay[1]["result"][0]["title"], "Source");
            assert_eq!(replay[1]["result"][0]["url"], "https://example.org/source");
            assert_eq!(replay[1]["result"][0]["rank"], 3);
            assert_eq!(replay[1]["is_error"], false);
            assert_eq!(replay[1]["empty"], json!([]));
            assert_eq!(replay[2]["signature"], "opaque-thought");
            assert_eq!(replay[3]["type"], "function_call");
            assert_eq!(replay[3]["id"], "client-call");
            assert_eq!(replay[3]["name"], tool.name);
            assert_eq!(replay[3]["arguments"]["sentinel"], 17);
            assert_eq!(replay[3]["signature"], "opaque-client");
            assert_eq!(replay[4]["type"], "function_result");
            assert_eq!(replay[4]["call_id"], "client-call");
            assert_eq!(replay[4]["name"], tool.name);
            assert_eq!(replay[4]["result"], "error: corrective tool result");
        }
    }
}

#[test]
fn ut_pap_027_rejects_mismatched_builtin_delta() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
    // COUNTEREXAMPLE: a search result changes a function call's type or silently loses its signature.
    let mut assembler = StreamAssembler::default();
    assembler.apply(&json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"c","name":"get_outline","arguments":{}}})).unwrap();
    let result = assembler.apply(&json!({"event_type":"step.delta","index":0,"delta":{"type":"google_search_result","signature":"private"}}));
    assert!(matches!(result, Err(LlmError::Protocol(_))));
}

#[test]
fn ut_pap_567_signature_errors_share_the_bounded_protocol_classifier() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-567
    // COUNTEREXAMPLE: missing signatures bypass recovery, or ordinary auth/transport failures are retried.
    for message in [
        "contents[7].parts[0]: Tool call part is missing thought_signature.",
        "Function call is missing a thought_signature in functionCall parts.",
    ] {
        assert!(protocol_invalid_message(message));
    }
    for message in [
        "invalid API key",
        "timeout",
        "Internal Server Error",
        "unsupported thought_signature setting",
    ] {
        assert!(!protocol_invalid_message(message));
    }
}

#[test]
fn ut_pap_027_streamed_search_discriminator_matches_configured_mode() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
    // COUNTEREXAMPLE: Google rejects correctly signed replay because SSE omitted search_type.
    for (kind, supplied, expected) in [
        ("google_search_call", None, Some("web_search")),
        (
            "google_search_call",
            Some("image_search"),
            Some("image_search"),
        ),
        ("code_execution_call", None, None),
    ] {
        let mut assembler = StreamAssembler::default();
        let mut step = json!({"type":kind,"id":"c1","signature":"opaque"});
        if let Some(mode) = supplied {
            step["search_type"] = json!(mode);
        }
        assembler
            .apply(&json!({"event_type":"step.start","index":0,"step":step}))
            .unwrap();
        let (value, _) = assembler.finish();
        assert_eq!(value["steps"][0]["search_type"].as_str(), expected);
        assert_eq!(value["steps"][0]["signature"], "opaque");
    }
    let mut assembler = StreamAssembler::default();
    assembler.apply(&json!({"event_type":"step.start","index":0,"step":{"type":"google_search_call","id":"c1"}})).unwrap();
    assembler.apply(&json!({"event_type":"step.delta","index":0,"delta":{"type":"google_search_call","search_type":"image_search","signature":"unchanged"}})).unwrap();
    let (value, _) = assembler.finish();
    assert_eq!(value["steps"][0]["search_type"], "image_search");
    assert_eq!(value["steps"][0]["signature"], "unchanged");
}

#[test]
fn ut_pap_567_tool_context_mismatch_enters_bounded_recovery() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-567
    // COUNTEREXAMPLE: a fresh document's exact tool-context rejection bypasses reconstruction.
    for message in [
        "contents[3].parts[0]: Tool type of tool_call part does not match with tool call context.",
        "event: error\ndata: {\"error\":{\"message\":\"contents[3].parts[0]: Tool type of tool_call part does not match with tool call context.\",\"code\":\"invalid_request\"},\"event_type\":\"error\"}",
    ] { assert!(protocol_invalid_message(message), "{message}"); }
    for message in [
        "tool_call name is not declared",
        "tool type is unsupported",
        "invalid function parameters",
        "context window exceeded",
        "invalid API key",
        "timeout",
    ] {
        assert!(!protocol_invalid_message(message), "{message}");
    }
}

#[test]
fn ut_pap_027_whole_response_search_mode_is_normalized_only_when_absent() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
    // COUNTEREXAMPLE: canonical GET/whole-response replay lacks search_type or rewrites opaque fields.
    for mode in [
        None,
        Some(json!("web_search")),
        Some(json!("image_search")),
        Some(json!(null)),
        Some(json!("")),
    ] {
        let mut steps = json!([
            {"type":"thought","signature":"thought-opaque","summary":[]},
            {"type":"google_search_call","id":"search","signature":"search-opaque","arguments":{"queries":["public topic"],"limit":0}},
            {"type":"google_search_result","call_id":"search","signature":"result-opaque","is_error":false,"result":[{"title":"","url":"https://example.org"}]},
            {"type":"code_execution_call","id":"code","signature":"code-opaque","arguments":{}},
            {"type":"function_call","id":"f1","name":"inspect_style","arguments":{"field":"colors"},"signature":"function-opaque"},
            {"type":"function_call","id":"f2","name":"inspect_style","arguments":{"field":"fonts"}}
        ]);
        if let Some(mode) = mode {
            steps[1]["search_type"] = mode;
        }
        let source = json!({"status":"requires_action","steps":steps});
        let ToolChatResponse::Calls(calls) = parse_interaction_response(&source).unwrap() else {
            panic!("expected calls")
        };
        let original_meta = calls[0].meta.clone();
        let messages = vec![
            ToolMessage::AssistantToolCalls(calls.clone()),
            ToolMessage::ToolResult {
                call_id: "f1".into(),
                name: "inspect_style".into(),
                content: "blue".into(),
            },
            ToolMessage::ToolResult {
                call_id: "f2".into(),
                name: "inspect_style".into(),
                content: "Arial".into(),
            },
        ];
        let body = request_body("gemini-4.8-flash", &messages, &[], true, Some("high"));
        let mut expected = steps.as_array().unwrap().clone();
        if expected[1].get("search_type").is_none() {
            expected[1]["search_type"] = json!("web_search");
        }
        expected.push(
            json!({"type":"function_result","call_id":"f1","name":"inspect_style","result":"blue"}),
        );
        expected.push(json!({"type":"function_result","call_id":"f2","name":"inspect_style","result":"Arial"}));
        assert_eq!(body["input"], json!(expected));
        assert_eq!(
            calls[0].meta, original_meta,
            "normalization must not mutate received metadata"
        );
        assert_eq!(source["steps"], steps);
    }
}

#[tokio::test]
async fn ut_pap_637_per_turn_context_recovery_is_bounded_and_cleanup_owned() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-637
    // COUNTEREXAMPLE: a rejected per-turn predecessor is reused, reconstruction
    // loses signed steps/results, retries repeat, or original cleanup ids vanish.
    use axum::{
        extract::{Path, State},
        routing::{delete, post},
        Json, Router,
    };
    use std::sync::{Arc, Mutex};
    const MISMATCH: &str =
        "contents[3].parts[0]: Tool type of tool_call part does not match with tool call context.";
    #[derive(Clone)]
    struct Seen {
        mode: &'static str,
        bodies: Arc<Mutex<Vec<serde_json::Value>>>,
        deletes: Arc<Mutex<Vec<String>>>,
    }
    async fn interact(
        State(state): State<Seen>,
        Json(body): Json<serde_json::Value>,
    ) -> axum::response::Response {
        let n = {
            let mut bodies = state.bodies.lock().unwrap();
            bodies.push(body);
            bodies.len()
        };
        if n == 1 || state.mode == "repeat" {
            let status = match state.mode {
                "auth" => 401,
                "server" => 500,
                "sse" => 200,
                _ => 400,
            };
            let message = if state.mode == "generic" {
                "invalid function parameters"
            } else {
                MISMATCH
            };
            return axum::response::Response::builder()
                .status(status)
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(format!(
                    "event: error\ndata: {}\n\n",
                    json!({"event_type":"error","error":{"message":message}})
                )))
                .unwrap();
        }
        let step = if n == 2 {
            json!({"type":"function_call","id":"c2","name":"inspect_style","arguments":{"field":"fonts"},"signature":"second-signature"})
        } else {
            json!({"type":"model_output","content":[{"type":"text","text":"Done"}]})
        };
        let frames = [
            json!({"event_type":"step.start","index":0,"step":step}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"interaction.completed","interaction":{"id":format!("stored-{n}"),"status":"completed"}}),
        ];
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(
                frames
                    .iter()
                    .map(|f| format!("data: {f}\n\n"))
                    .collect::<String>(),
            ))
            .unwrap()
    }
    async fn remove(State(state): State<Seen>, Path(id): Path<String>) -> Json<serde_json::Value> {
        state.deletes.lock().unwrap().push(id);
        Json(json!({}))
    }
    for mode in [
        "success", "repeat", "first", "auth", "generic", "server", "sse",
    ] {
        let state = Seen {
            mode,
            bodies: Arc::new(Mutex::new(Vec::new())),
            deletes: Arc::new(Mutex::new(Vec::new())),
        };
        let app = Router::new()
            .route("/v1beta/interactions", post(interact))
            .route("/v1beta/interactions/{id}", delete(remove))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Arc::new(
            GeminiClient::new(
                format!("http://{address}"),
                "gemini-4.8-flash".into(),
                "test-key".into(),
                true,
                Some("high".into()),
            )
            .with_chaining(true),
        );
        let mut chain = super::super::ChainState::new(client.clone());
        if mode != "first" {
            chain.advance("stored-original".into(), 2);
        }
        let steps = json!([
            {"type":"google_search_call","id":"search","arguments":{"queries":["public topic"]},"signature":"search-signature"},
            {"type":"google_search_result","call_id":"search","result":[],"is_error":false,"signature":"result-signature"},
            {"type":"function_call","id":"c1","name":"get_outline","arguments":{},"signature":"original-signature"}
        ]);
        let ToolChatResponse::Calls(calls) =
            parse_interaction_response(&json!({"steps":steps})).unwrap()
        else {
            panic!()
        };
        let tools = [ToolSpec {
            name: "inspect_style".into(),
            description: "Read style".into(),
            parameters: json!({"type":"object"}),
        }];
        let mut messages = vec![
            ToolMessage::System("Retain this system instruction".into()),
            ToolMessage::User("Research then read style".into()),
            ToolMessage::AssistantToolCalls(calls),
            ToolMessage::ToolResult {
                call_id: "c1".into(),
                name: "get_outline".into(),
                content: "Original read result".into(),
            },
        ];
        let sink = |_: &str| {};
        let outcome = client
            .chat_tools_chained(
                messages.clone(),
                &tools,
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await;
        let mut dispatched = Vec::new();
        if let Ok(step) = &outcome {
            let ToolChatResponse::Calls(calls) = &step.response else {
                panic!("expected continuation call")
            };
            dispatched.extend(calls.iter().map(|c| c.id.clone()));
            messages.push(ToolMessage::AssistantToolCalls(calls.clone()));
            messages.push(ToolMessage::ToolResult {
                call_id: "c2".into(),
                name: "inspect_style".into(),
                content: "Arial".into(),
            });
            let final_step = client
                .chat_tools_chained(
                    messages.clone(),
                    &tools,
                    &mut chain,
                    ToolStreamSinks::output_only(&sink),
                )
                .await
                .unwrap();
            assert!(
                matches!(final_step.response, ToolChatResponse::Message(ref text) if text == "Done")
            );
        }
        chain.close().await;
        let bodies = state.bodies.lock().unwrap();
        let deleted = state.deletes.lock().unwrap();
        if mode == "success" {
            assert!(outcome.is_ok(), "{outcome:?}");
            assert_eq!(
                dispatched,
                ["c2"],
                "the completed c1 must not execute again"
            );
            assert_eq!(bodies.len(), 3);
            assert_eq!(bodies[0]["previous_interaction_id"], "stored-original");
            assert_eq!(
                bodies[0]["input"],
                json!([{"type":"function_result","call_id":"c1","name":"get_outline","result":"Original read result"}])
            );
            for (index, upto) in [(1, 4), (2, 6)] {
                let mut expected = request_body(
                    "gemini-4.8-flash",
                    &messages[..upto],
                    &tools,
                    true,
                    Some("high"),
                );
                expected["store"] = json!(true);
                expected["stream"] = json!(true);
                expected["background"] = json!(true);
                assert_eq!(
                    bodies[index], expected,
                    "full request fields at step {index}"
                );
                assert_eq!(bodies[index]["input"][1]["search_type"], "web_search");
            }
            assert_eq!(*deleted, ["stored-original", "stored-2", "stored-3"]);
        } else {
            assert!(outcome.is_err(), "{mode}");
            assert_eq!(bodies.len(), if mode == "repeat" { 2 } else { 1 }, "{mode}");
            if mode == "repeat" {
                assert!(bodies[1].get("previous_interaction_id").is_none());
            }
            assert_eq!(
                *deleted,
                if mode == "first" {
                    vec![]
                } else {
                    vec!["stored-original".to_string()]
                },
                "{mode}"
            );
        }
    }
}
