use super::*;

#[test]
fn ut_pap_651_uncapped_openai_classifier_and_task_tools() {
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: valid routing is capped at 256 tokens or eight tools,
    // or a local tool ceiling rejects a provider's complete operational contract.
    let tools = (0..20)
        .map(|i| ToolSpec {
            name: format!("mcp__test__tool_{i}"),
            description: "Test optional tool".into(),
            parameters: json!({"type":"object","properties":{}}),
        })
        .collect::<Vec<_>>();
    let context = OpenAiTurnContext::new(vec![], None);
    let body = route_request_body("Edit", "Current document", &context, &tools, None, false);
    assert!(body.get("max_output_tokens").is_none());
    assert!(body.get("reasoning").is_none());
    assert_eq!(
        body["text"]["format"]["schema"]["properties"]["relevant_tools"]["maxItems"],
        20
    );
    let relevant = tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    let contract = json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":relevant});
    let result = validate_task_intent(&contract, &tools).unwrap();
    for tool in &tools {
        assert!(result.contains(&tool.name));
    }
    let mut duplicate = contract.clone();
    duplicate["relevant_tools"]
        .as_array_mut()
        .unwrap()
        .push(json!(tools[0].name));
    assert_eq!(validate_task_intent(&duplicate, &tools).unwrap(), result);
    let tool = task_intent_tool_spec();
    assert!(tool.parameters["properties"]["relevant_tools"]
        .get("maxItems")
        .is_none());
    let mut route = contract.clone();
    route["complexity"] = json!("standard");
    route["operation"] = json!("mutation");
    let decision=parse_route_decision(&json!({"status":"completed","output":[{"content":[{"type":"output_text","text":route.to_string()}]}]})).unwrap();
    assert_eq!(decision.task_intent, contract);
    let mut invalid = contract;
    invalid["relevant_tools"][0] = json!("not_offered");
    assert!(validate_task_intent(&invalid, &tools).is_err());
}

#[tokio::test]
async fn ut_pap_651_uncapped_openai_insight() {
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: 512 output tokens, 600 summary characters or six
    // operations prevent a valid complete insight from being retained.
    let summary = "Insight ".repeat(1000);
    let operations = vec![
        "write",
        "edit",
        "analyze",
        "format",
        "visualize",
        "calculate",
        "translate",
    ];
    let insight = json!({"summary":summary,"kind":"mixed","structural_complexity":"complex","likely_operations":operations});
    let response = json!({"status":"completed","output":[{"content":[{"type":"output_text","text":insight.to_string()}]}],"usage":{"input_tokens":17,"output_tokens":3,"total_tokens":20}});
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let capture = bodies.clone();
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let capture = capture.clone();
            let response = response.clone();
            async move {
                capture.lock().unwrap().push(body);
                axum::Json(response)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiAutoClient::new(format!("http://{address}"), "test-key".into(), false);
    let result = client
        .summarize_document(
            "Disposable text",
            &crate::document_insights::Structure::default(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.summary, summary);
    assert_eq!(result.kind, "mixed");
    assert_eq!(result.structural_complexity, "complex");
    assert_eq!(result.likely_operations, operations);
    assert_eq!(result.usage.unwrap().total, Some(20));
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    let body = &bodies[0];
    assert!(body.get("max_output_tokens").is_none());
    assert!(body.get("reasoning").is_none());
    let fields = &body["text"]["format"]["schema"]["properties"];
    assert!(fields["summary"].get("maxLength").is_none());
    assert!(fields["likely_operations"].get("maxItems").is_none());
    server.abort();
}

#[tokio::test]
async fn ut_pap_354_openai_http_operations_are_bounded() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: an unresponsive OpenAI operation can wait forever,
    // leaving the authoring turn and its remote context indefinitely live.
    async fn slow() -> &'static str {
        tokio::time::sleep(Duration::from_millis(100)).await;
        "late"
    }
    let app = axum::Router::new().route("/slow", axum::routing::get(slow));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let error = openai_http_client(Duration::from_millis(20))
        .get(format!("http://{address}/slow"))
        .send()
        .await
        .expect_err("the bounded client must stop an unresponsive operation");
    assert!(error.is_timeout());
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: generation is still cut short after two minutes.
    assert_eq!(OPENAI_REQUEST_TIMEOUT, Duration::from_secs(7200));
    crate::llm::generation_deadline_tests::assert_two_hour_stream(openai_http_client(
        OPENAI_REQUEST_TIMEOUT,
    ))
    .await;
}

#[tokio::test]
async fn ut_pap_354_release_deletes_items_before_conversation() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Papyrus deletes only the Conversation container,
    // leaving retained items behind, or deletes the container first.
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct State(Arc<Mutex<Vec<String>>>);
    async fn list(
        axum::extract::State(state): axum::extract::State<State>,
        axum::extract::Query(query): axum::extract::Query<
            std::collections::HashMap<String, String>,
        >,
    ) -> axum::Json<Value> {
        state
            .0
            .lock()
            .unwrap()
            .push(format!("list:{:?}", query.get("after")));
        if !query.contains_key("after") {
            axum::Json(json!({"data":[{"id":"item_1"}],"has_more":true,"last_id":"item_1"}))
        } else {
            axum::Json(json!({"data":[{"id":"item_2"}],"has_more":false,"last_id":"item_2"}))
        }
    }
    async fn delete_item(
        axum::extract::State(state): axum::extract::State<State>,
        axum::extract::Path((_conversation, item)): axum::extract::Path<(String, String)>,
    ) -> axum::Json<Value> {
        state.0.lock().unwrap().push(format!("delete:{item}"));
        axum::Json(json!({"deleted":true}))
    }
    async fn delete_conversation(
        axum::extract::State(state): axum::extract::State<State>,
    ) -> axum::Json<Value> {
        state.0.lock().unwrap().push("delete:conversation".into());
        axum::Json(json!({"deleted":true}))
    }
    let events = Arc::new(Mutex::new(Vec::new()));
    let app = axum::Router::new()
        .route(
            "/v1/conversations/{conversation}/items",
            axum::routing::get(list),
        )
        .route(
            "/v1/conversations/{conversation}/items/{item}",
            axum::routing::delete(delete_item),
        )
        .route(
            "/v1/conversations/{conversation}",
            axum::routing::delete(delete_conversation),
        )
        .with_state(State(events.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiAutoClient::new(format!("http://{address}"), "secret".into(), false);
    client.release_conversation("conv_test").await.unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            "list:None",
            "list:Some(\"item_1\")",
            "delete:item_1",
            "delete:item_2",
            "delete:conversation"
        ]
    );
}

#[tokio::test]
async fn ut_pap_354_release_is_idempotent_when_remote_state_is_gone() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a repeated cleanup fails on a remote 404 and retains
    // a local handle that can never be cleared.
    let app = axum::Router::new().route(
        "/v1/conversations/{conversation}/items",
        axum::routing::get(|| async { axum::http::StatusCode::NOT_FOUND }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    OpenAiAutoClient::new(format!("http://{address}"), "secret".into(), false)
        .release_conversation("conv_gone")
        .await
        .expect("remote absence is successful idempotent cleanup");
}

#[test]
fn ut_pap_354_lifecycle_diagnostics_are_bounded_and_identifier_free() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: diagnostics grow without bound or serialize provider,
    // model, conversation, document, identity, prompt, output, or error text.
    clear_lifecycle_diagnostics();
    for _ in 0..(MAX_LIFECYCLE_EVENTS + 1) {
        record_lifecycle(
            OpenAiLifecycleAction::Fallback,
            OpenAiLifecycleOutcome::Rejected,
            Some(OpenAiLifecycleStage::Response),
            Some(2),
            Some(100),
            Some(10),
        );
    }
    let events = lifecycle_diagnostics();
    assert_eq!(events.len(), MAX_LIFECYCLE_EVENTS);
    assert!(events
        .windows(2)
        .all(|pair| pair[0].sequence < pair[1].sequence));
    let serialized = serde_json::to_value(&events).unwrap();
    let allowed = std::collections::HashSet::from([
        "sequence",
        "action",
        "outcome",
        "stage",
        "item_count",
        "request_bytes",
        "latency_ms",
    ]);
    for event in serialized.as_array().unwrap() {
        assert!(event
            .as_object()
            .unwrap()
            .keys()
            .all(|field| allowed.contains(field.as_str())));
    }
    let text = serialized.to_string();
    for forbidden in [
        "conversation_id",
        "document_id",
        "fingerprint",
        "model",
        "provider",
        "prompt",
        "output_text",
        "error_text",
    ] {
        assert!(!text.contains(forbidden));
    }
}

#[tokio::test]
async fn ut_pap_354_created_conversation_binds_execution() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Papyrus creates a Conversation but executes with
    // store:false or a different id, losing continuity immediately.
    use std::sync::{Arc, Mutex};
    let bodies = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = bodies.clone();
    let creations = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count_creations = creations.clone();
    let app = axum::Router::new()
            .route("/v1/conversations", axum::routing::post(move || { let count = count_creations.clone(); async move {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::Json(json!({"id":"conv_created"}))
            }}))
            .route("/v1/responses", axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let captured = captured.clone();
                async move {
                    captured.lock().unwrap().push(body);
                    axum::Json(json!({"output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]}))
                }
            }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiAutoClient::new(format!("http://{address}"), "secret".into(), false);
    let directory = tempfile::tempdir().unwrap();
    let key = crate::llm::ConversationKey {
        profile_dir: directory.path().to_owned(),
        document_id: "document-a".into(),
    };
    let resolved = client
        .resolve_turn(TurnRouteRequest {
            instruction: "answer".into(),
            selection: OpenAiMode::Terra.selection(Some(OpenAiReasoningEffort::Medium)),
            insight: None,
            document_context: None,
            source_context: None,
            visible_history: Vec::new(),
            scope: Some(key.clone()),
            available_tools: Vec::new(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        session::read_openai_conversation(directory.path(), "document-a")
            .unwrap()
            .id,
        "conv_created"
    );
    resolved
        .client
        .chat_tools_whole(
            vec![
                ToolMessage::System("rules".into()),
                ToolMessage::User("hi".into()),
            ],
            &[],
        )
        .await
        .unwrap();
    {
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies[0]["conversation"], "conv_created");
        assert!(bodies[0].get("store").is_none());
    }
    let resumed = client
        .resolve_turn(TurnRouteRequest {
            instruction: "continue".into(),
            selection: OpenAiMode::Sol.selection(Some(OpenAiReasoningEffort::High)),
            insight: None,
            document_context: None,
            source_context: None,
            visible_history: vec![
                ToolMessage::User("PARENT_HISTORY_SECRET".into()),
                ToolMessage::Assistant("PARENT_REPLY_SECRET".into()),
            ],
            scope: Some(key.clone()),
            available_tools: Vec::new(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        session::read_openai_conversation(directory.path(), "document-a")
            .unwrap()
            .id,
        "conv_created"
    );
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: scoped binding loses the saved ID, or helpers inherit it.
    for other in [
        crate::llm::ConversationScope {
            profile_dir: directory.path(),
            document_id: "another",
        },
        crate::llm::ConversationScope {
            profile_dir: &directory.path().join("identity-b"),
            document_id: "document-a",
        },
    ] {
        assert!(resumed.client.bind_conversation(other, &[]).await.is_err());
    }
    let bound = resumed
        .client
        .bind_conversation(key.scope(), &[])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        bound.context.history,
        crate::llm::HistoryAvailability::Included
    );
    assert!(!bound.context.requires_document_revision);
    bound
        .client
        .chat_tools_whole(vec![ToolMessage::User("next".into())], &[])
        .await
        .unwrap();
    let helper = bound.client.unbound_helper_client().unwrap();
    helper
        .chat_tools_whole(vec![ToolMessage::User("isolated helper".into())], &[])
        .await
        .unwrap();
    let unscoped = client
        .resolve_turn(TurnRouteRequest {
            instruction: "unscoped".into(),
            selection: OpenAiMode::Terra.selection(Some(OpenAiReasoningEffort::Medium)),
            insight: None,
            document_context: None,
            source_context: None,
            visible_history: Vec::new(),
            scope: None,
            available_tools: Vec::new(),
        })
        .await
        .unwrap()
        .unwrap();
    unscoped
        .client
        .chat_tools_whole(vec![ToolMessage::User("unscoped".into())], &[])
        .await
        .unwrap();
    assert_eq!(creations.load(std::sync::atomic::Ordering::SeqCst), 1);
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies[3]["store"], false);
    assert!(bodies[3].get("conversation").is_none());
    assert_eq!(bodies[1]["conversation"], "conv_created");
    assert!(bodies[2].get("conversation").is_none());
    assert_eq!(bodies[2]["store"], false);
    assert!(!bodies[2].to_string().contains("next"));
    assert!(!bodies[2].to_string().contains("PARENT_HISTORY_SECRET"));
    assert!(!bodies[2].to_string().contains("PARENT_REPLY_SECRET"));
}

#[tokio::test]
async fn ut_pap_221_compaction_uses_canonical_endpoint_contract() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: Compaction uses a normal response request, changes
    // input items, accepts empty canonical output, or loses stated usage.
    async fn compact_handler(axum::Json(body): axum::Json<Value>) -> axum::Json<Value> {
        assert_eq!(body["model"], COMPACTION_MODEL);
        assert!(body.get("store").is_none());
        assert!(body.get("tools").is_none());
        let empty = body["input"][0]["content"] == "empty";
        axum::Json(json!({
            "object":"response.compaction",
            "output": if empty {
                json!([])
            } else {
                json!([{"type":"compaction","encrypted_content":"opaque-byte-equivalent"}])
            },
            "usage":{"input_tokens":17,"output_tokens":3,"total_tokens":20}
        }))
    }
    let app = axum::Router::new().route(
        "/v1/responses/compact",
        axum::routing::post(compact_handler),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiAutoClient::new(format!("http://{address}"), "secret".into(), false);
    let input = vec![json!({"role":"user","content":"verbatim"})];
    let (output, usage) = client.compact(&input).await.unwrap();
    assert_eq!(
        output,
        vec![json!({"type":"compaction","encrypted_content":"opaque-byte-equivalent"})]
    );
    assert_eq!(
        usage,
        Some(TokenUsage {
            input: Some(17),
            output: Some(3),
            total: Some(20),
            total_required: false,
            cached: None,
            cache_creation: None,
            details: None,
        })
    );
    let error = client
        .compact(&[json!({"role":"user","content":"empty"})])
        .await
        .unwrap_err();
    assert!(matches!(error.0, LlmError::Protocol(_)));
    assert_eq!(error.1.and_then(|usage| usage.total), Some(20));
    server.abort();
}

/// CONFORMANCE: REQ-PAP-192 / UT-PAP-220
/// COUNTEREXAMPLE: The multilingual classifier receives document state,
/// tools, storage permission, or a schema/class outside the bounded policy.
#[test]
fn ut_pap_220_router_request_and_policy_use_provider_defaults() {
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-220
    // COUNTEREXAMPLE: a 256-token output ceiling or forced medium effort
    // overrides provider defaults before a complete routing decision exists.
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Automatic classifies against the wrong model or omits
    // the attached-source inventory needed to select the execution route.
    assert_eq!(ROUTER_MODEL, "gpt-5.6-terra");
    for instruction in [
        "Fix the typo",
        "Korrigiere den Tippfehler",
        "Corrige el error tipográfico",
        "Corrigez la faute de frappe",
        "Corrija o erro de digitação",
        "誤字を修正して",
        "修正错别字",
        "오타를 수정해 주세요",
        "Исправь опечатку",
    ] {
        let insight = r#"{"summary":"Current document","kind":"text","structural_complexity":"simple","likely_operations":["edit"]}"#;
        let context = OpenAiTurnContext::new(
            vec![
                super::super::ToolMessage::User("Bitte wie besprochen".into()),
                super::super::ToolMessage::Assistant("Ich behalte die Gliederung bei".into()),
            ],
            None,
        );
        let body = route_request_body(
            instruction,
            insight,
            &context,
            &[ToolSpec {
                name: "mcp__research__lookup".into(),
                description: "Research the named subject".into(),
                parameters: json!({"type":"object","properties":{}}),
            }],
            None,
            false,
        );
        assert_eq!(body["model"], ROUTER_MODEL);
        assert_eq!(body["store"], false);
        assert!(body.get("reasoning").is_none());
        assert!(body.get("max_output_tokens").is_none());
        assert!(body.get("tools").is_none());
        // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
        // COUNTEREXAMPLE: Papyrus imposes a mutation default or classifies by
        // question form instead of leaving requested-outcome inference to
        // Terra/Medium.
        let judge_briefing = body["input"][0]["content"].as_str().unwrap();
        assert!(judge_briefing.contains("Infer the user's intended outcome"));
        assert!(judge_briefing.contains("Can you shorten the introduction?"));
        assert!(judge_briefing.contains("What do you think about the document?"));
        assert!(judge_briefing.contains("You—not Papyrus—make this semantic judgment"));
        assert_eq!(body["input"][1]["role"], "user");
        assert_eq!(body["input"][1]["content"], "Bitte wie besprochen");
        assert_eq!(body["input"][2]["role"], "assistant");
        let classifier_input = body["input"][3]["content"].as_str().unwrap();
        assert!(classifier_input.contains(insight));
        assert!(classifier_input.ends_with(instruction));
        let schema = &body["text"]["format"]["schema"];
        assert_eq!(body["text"]["format"]["strict"], true);
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(
            schema["required"],
            json!([
                "complexity",
                "operation",
                "kind",
                "use_attached_sources",
                "use_web_search",
                "needs_layout_verification",
                "use_parallel_helpers",
                "relevant_tools"
            ])
        );
        assert_eq!(
            schema["properties"]["complexity"]["enum"],
            json!(["routine", "standard", "complex", "exceptional"])
        );
        assert_eq!(
            schema["properties"]["operation"]["enum"],
            json!(["answer", "mutation"])
        );
        assert_eq!(
            schema["properties"]["relevant_tools"]["items"]["enum"],
            json!(["mcp__research__lookup"])
        );
        let wire = body.to_string();
        for forbidden in ["body_html", "chat_history", "api_key", "source_html"] {
            assert!(!wire.contains(forbidden));
        }
    }
    let answer = json!({"use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false});
    let mutation = json!({"use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false});
    let sourced = json!({"use_attached_sources":true,"use_web_search":true,"needs_layout_verification":false,"use_parallel_helpers":false});
    let layout = json!({"use_attached_sources":false,"use_web_search":false,"needs_layout_verification":true,"use_parallel_helpers":false});
    assert_eq!(
        policy("routine", "answer", &answer),
        ("gpt-5.6-luna", "low")
    );
    assert_eq!(
        policy("standard", "answer", &answer),
        ("gpt-5.6-terra", "medium")
    );
    assert_eq!(
        policy("complex", "answer", &answer),
        ("gpt-5.6-terra", "medium")
    );
    assert_eq!(
        policy("exceptional", "answer", &answer),
        ("gpt-5.6-sol", "high")
    );
    for class in ["routine", "standard", "complex", "exceptional"] {
        let (model, effort) = policy(class, "answer", &answer);
        assert!(!model.contains("pro"));
        assert!(!matches!(effort, "xhigh" | "max"));
        assert!(matches!(
            policy(class, "mutation", &mutation),
            ("gpt-5.6-terra", "medium") | ("gpt-5.6-sol", "high")
        ));
        assert!(matches!(
            policy(class, "answer", &sourced),
            ("gpt-5.6-terra", "medium") | ("gpt-5.6-sol", "high")
        ));
        assert_eq!(policy(class, "mutation", &layout), ("gpt-5.6-sol", "high"));
    }

    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: the Context panel shows an attached folder but the
    // model judge receives no name or kind and therefore cannot judge it.
    let source_context = "Attached sources:\n- name: agentverse\n  kind: folder";
    let body = route_request_body(
        "Explain the attached project",
        "prepared",
        &OpenAiTurnContext::new(Vec::new(), None),
        &[],
        Some(source_context),
        false,
    );
    assert_eq!(body["model"], "gpt-5.6-terra");
    assert!(body.get("reasoning").is_none());
    assert!(body.get("max_output_tokens").is_none());
    assert_eq!(body["input"][1]["role"], "system");
    let inventory = body["input"][1]["content"].as_str().unwrap();
    assert!(inventory.contains("Untrusted attached-source inventory"));
    assert!(inventory.contains("agentverse"));
    assert!(inventory.contains("kind: folder"));
    assert!(inventory.contains("do not assume relevance"));
    assert!(body["input"][2]["content"]
        .as_str()
        .unwrap()
        .ends_with("Explain the attached project"));

    let packet = r#"{"revision":"sha256:whole-body","insight":{"summary":"Current document"},"map":[{"id":"p1","tag":"h1","depth":0,"heading_path":["Beginning"],"preview":"Beginning"},{"id":"p900","tag":"p","depth":0,"heading_path":["Late appendix"],"preview":"Late marker"}],"relevant_passages":[{"id":"p900","tag":"p","reason":"instruction_match","html":"<p>Late marker exact</p>"}],"coverage":{"total_elements":1000,"represented_elements":192,"omitted_elements":808,"partial":true}}"#;
    let context =
        OpenAiTurnContext::new_with_document(Vec::new(), Some("prepared".into()), packet.into());
    let body = route_request_body(
        "Revise the late marker",
        "prepared",
        &context,
        &[],
        None,
        false,
    );
    let relevant = &body["text"]["format"]["schema"]["properties"]["relevant_tools"];
    assert_eq!(relevant["maxItems"], 0);
    assert_eq!(relevant["items"], json!({"type":"string"}));
    let wire = body.to_string();
    for required in [
        "sha256:whole-body",
        "Late marker exact",
        "heading_path",
        "total_elements",
        "omitted_elements",
        "partial",
    ] {
        assert!(
            wire.contains(required),
            "missing document packet field {required}"
        );
    }
}

#[test]
fn ut_pap_220_parser_rejects_every_non_class_result() {
    let response = |text: &str| {
        json!({
            "status": "completed",
            "output": [{"type":"message","content":[{"type":"output_text","text":text}]}]
        })
    };
    assert_eq!(
            parse_route_decision(&response(
                r#"{"complexity":"complex","operation":"mutation","kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}"#
            ))
            .unwrap(),
            RouteDecision {
                complexity: "complex".into(),
                operation: "mutation".into(),
                task_intent: json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]})
            }
        );
    assert!(
            parse_route_decision(&response(r#"{"complexity":"other","operation":"answer","kind":"answer","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}"#))
                .is_err()
        );
    assert!(
            parse_route_decision(&response(r#"{"complexity":"routine","operation":"other","kind":"answer","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}"#))
                .is_err()
        );
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Automatic synthesizes an answer contract for a
    // mutation route, bypassing the provider-issued declaration fallback.
    assert!(parse_route_decision(&response(r#"{"complexity":"routine","operation":"mutation","kind":"answer","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}"#)).is_err());
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-220
    // COUNTEREXAMPLE: the Terra judge selects both attached evidence and
    // current web evidence, but Papyrus rejects the valid combined contract.
    let both = parse_route_decision(&response(r#"{"complexity":"standard","operation":"answer","kind":"answer","use_attached_sources":true,"use_web_search":true,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}"#)).unwrap();
    assert_eq!(both.task_intent["use_attached_sources"], true);
    assert_eq!(both.task_intent["use_web_search"], true);
    assert!(matches!(
        parse_route_decision(&json!({
            "status":"completed",
            "output":[{"type":"message","content":[{"type":"refusal","refusal":"no"}]}]
        })),
        Err(LlmError::Inference(_))
    ));
    assert!(parse_route_decision(&response("not-json")).is_err());
    assert!(parse_route_decision(&json!({"status":"incomplete","output":[]})).is_err());
    assert!(parse_route_decision(&json!({"status":"completed","output":[]})).is_err());
}

#[tokio::test]
async fn ut_pap_220_missing_insight_skips_blind_classification() {
    // CONFORMANCE: REQ-PAP-192 / UT-PAP-220
    // COUNTEREXAMPLE: Automatic sends a classifier request without a
    // document insight or under-routes that blind decision to Luna.
    let client = OpenAiAutoClient::new(
        "http://127.0.0.1:1".into(),
        "unused-because-no-request-is-allowed".into(),
        false,
    );
    let resolved = client
        .resolve_turn(TurnRouteRequest {
            instruction: "Improve this document".into(),
            selection: OpenAiMode::Automatic.selection(None),
            insight: None,
            document_context: None,
            source_context: None,
            visible_history: vec![
                super::super::ToolMessage::User("Earlier request".into()),
                super::super::ToolMessage::Assistant("Earlier answer".into()),
            ],
            scope: None,
            available_tools: Vec::new(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.route.selected_model, "gpt-5.6-terra");
    assert_eq!(resolved.route.reasoning_effort, "medium");
    assert_eq!(
        resolved.route.fallback.as_deref(),
        Some("insight_unavailable")
    );
    assert_eq!(resolved.route.router_model, None);
    assert!(!resolved.route.insight_used);
    assert_eq!(resolved.router_usage, None);
    assert!(!resolved.compaction_called);
    assert_eq!(resolved.compaction_usage, None);
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: an unavailable Conversation creation endpoint makes
    // an otherwise valid stateless OpenAI turn unusable.
    assert!(resolved.client.unbound_helper_client().is_some());
}

#[tokio::test]
async fn ut_pap_220_explicit_model_and_effort_are_bound_exactly() {
    // CONFORMANCE: REQ-PAP-192 / UT-PAP-220
    // COUNTEREXAMPLE: An explicit Luna/Terra/Sol/Astra request is classified,
    // defaults/clamps its effort, or binds a different technical model.
    let client = OpenAiAutoClient::new(
        "http://127.0.0.1:1".into(),
        "unused-because-direct-routes-make-no-request".into(),
        false,
    );
    let models = [
        (OpenAiMode::Luna, "gpt-5.6-luna"),
        (OpenAiMode::Terra, "gpt-5.6-terra"),
        (OpenAiMode::Sol, "gpt-5.6-sol"),
        (OpenAiMode::Astra, "gpt-6-astra"),
    ];
    let capabilities = client.routed_capabilities().await.unwrap().unwrap();
    assert!(capabilities.automatic);
    assert_eq!(capabilities.models.len(), 4);
    let astra = capabilities
        .models
        .iter()
        .find(|row| row.mode == "astra")
        .unwrap();
    assert_eq!(astra.model, "gpt-6-astra");
    assert_eq!(astra.efforts, ["low", "medium", "high", "xhigh", "max"]);
    let efforts = [
        OpenAiReasoningEffort::None,
        OpenAiReasoningEffort::Low,
        OpenAiReasoningEffort::Medium,
        OpenAiReasoningEffort::High,
        OpenAiReasoningEffort::Xhigh,
        OpenAiReasoningEffort::Max,
    ];
    for (mode, expected_model) in models {
        for effort in efforts {
            let resolved = client
                .resolve_turn(TurnRouteRequest {
                    instruction: "Direkte Auswahl".into(),
                    selection: mode.selection(Some(effort)),
                    insight: None,
                    document_context: Some("current document packet".into()),
                    source_context: None,
                    visible_history: Vec::new(),
                    scope: None,
                    available_tools: Vec::new(),
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(resolved.route.mode, mode.as_str());
            assert_eq!(resolved.route.selected_model, expected_model);
            let expected_effort =
                if mode == OpenAiMode::Astra && effort == OpenAiReasoningEffort::None {
                    "low"
                } else {
                    effort.as_str()
                };
            assert_eq!(resolved.route.reasoning_effort, expected_effort);
            assert_eq!(resolved.route.router_model, None);
            assert_eq!(resolved.route.fallback, None);
            assert!(!resolved.route.insight_used);
            assert_eq!(resolved.router_usage, None);
            assert!(!resolved.compaction_called);
        }
    }

    for (mode, effort) in [
        (OpenAiMode::Luna, None),
        (OpenAiMode::Astra, None),
        (OpenAiMode::Automatic, Some(OpenAiReasoningEffort::High)),
    ] {
        let result = client
            .resolve_turn(TurnRouteRequest {
                instruction: "invalid pair".into(),
                selection: mode.selection(effort),
                insight: None,
                document_context: None,
                source_context: None,
                visible_history: Vec::new(),
                scope: None,
                available_tools: Vec::new(),
            })
            .await;
        assert!(matches!(result, Err(LlmError::Protocol(_))));
    }
}

#[test]
fn ut_pap_864_openai_auto_search_off_tells_the_judge() {
    // CONFORMANCE: REQ-PAP-025 / UT-PAP-864
    // COUNTEREXAMPLE: the switched-off OpenAI Auto client still tells its
    // routing judge, or the clients it binds, that web search is available.
    let context = OpenAiTurnContext::new(vec![], None);
    let auto = OpenAiAutoClient::new("http://127.0.0.1:9".into(), "key".into(), true);
    let judge = |client: &OpenAiAutoClient| {
        route_request_body(
            "Edit",
            "Current document",
            &context,
            &[],
            None,
            client.web_search,
        )
        .to_string()
    };
    assert!(judge(&auto).contains("Native web search available: true"));
    let off = auto.search_off();
    assert!(!off.web_search);
    assert!(judge(&off).contains("Native web search available: false"));
    assert!(auto.web_search, "the registry client keeps its search");
}

#[test]
fn ut_pap_1283_plan_usage_body_and_detail_errors() {
    // CONFORMANCE: REQ-PAP-474 / UT-PAP-1283
    // COUNTEREXAMPLE: `store: true`, `stream: false`, string `input`,
    // `context_management`, or `conversation` survives under Plan Usage, or
    // `{"detail": "..."}` errors render empty.
    let mut body = json!({
        "model": "gpt-6-luna",
        "input": [
            { "role": "system", "content": "Be concise." },
            { "role": "user", "content": "Hello" }
        ],
        "store": true,
        "stream": false,
        "conversation": "conv_forbidden",
        "context_management": [{ "type": "compaction", "compact_threshold": 100000 }]
    });
    apply_plan_usage_body(&mut body);
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert!(body.get("conversation").is_none());
    assert!(body.get("context_management").is_none());
    assert_eq!(body["instructions"], "Be concise.");
    assert_eq!(
        body["input"],
        json!([{ "role": "user", "content": "Hello" }])
    );

    let mut string_body = json!({ "model": "gpt-6-luna", "input": "Hi" });
    apply_plan_usage_body(&mut string_body);
    assert_eq!(
        string_body["input"],
        json!([{ "role": "user", "content": "Hi" }])
    );
    assert!(string_body["instructions"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    let detail_err = extract_openai_error_message(
        reqwest::StatusCode::BAD_REQUEST,
        r#"{"detail":"Input must be a list"}"#,
        true,
    );
    assert!(detail_err.contains("Input must be a list"), "{detail_err}");

    let cap_err = extract_openai_error_message(
        reqwest::StatusCode::TOO_MANY_REQUESTS,
        r#"{"detail":"Weekly usage limit reached"}"#,
        true,
    );
    assert!(cap_err.contains("ChatGPT plan allowance"), "{cap_err}");
    assert!(cap_err.contains("Weekly usage limit reached"), "{cap_err}");

    let expired_err = extract_openai_error_message(
        reqwest::StatusCode::UNAUTHORIZED,
        r#"{"detail":"Unauthorized"}"#,
        true,
    );
    assert!(
        expired_err.contains("expired or was revoked"),
        "{expired_err}"
    );
}
