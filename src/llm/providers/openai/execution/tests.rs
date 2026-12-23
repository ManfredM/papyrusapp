use super::*;

fn assert_model_led(phase: &PhaseRequest) {
    assert!(
        phase.tool_choice.is_none(),
        "ordinary conversation must not require a tool phase ({})",
        phase.name
    );
}

fn phase_names(phase: &PhaseRequest) -> Vec<&str> {
    phase.tools.iter().map(|tool| tool.name.as_str()).collect()
}

fn assert_no_null_structural_keywords(value: &Value) {
    match value {
        Value::Object(object) => {
            for keyword in ["properties", "items", "anyOf", "oneOf", "allOf", "$defs"] {
                assert_ne!(
                    object.get(keyword),
                    Some(&Value::Null),
                    "OpenAI schema must not emit {keyword}:null in {value}"
                );
            }
            for child in object.values() {
                assert_no_null_structural_keywords(child);
            }
        }
        Value::Array(values) => {
            for child in values {
                assert_no_null_structural_keywords(child);
            }
        }
        _ => {}
    }
}

fn assert_required_names(schema: &Value, expected: &[&str], message: &str) {
    let mut actual = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{message}");
}

#[test]
fn ut_pap_334_helper_tools_are_openai_strict_and_field_complete() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: helpers still advertise live-document submit_changes.
    let client = OpenAiResponsesClient::new(
        "https://api.openai.invalid".into(),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let specs = crate::authoring::helper_tool_specs();
    assert!(
        specs.iter().any(|spec| spec.name == "submit_report"),
        "helpers submit findings with submit_report"
    );
    assert!(
        !specs.iter().any(|spec| spec.name == "submit_changes"),
        "helpers must not advertise live-document submit_changes"
    );
    let report_spec = specs
        .iter()
        .find(|spec| spec.name == "submit_report")
        .unwrap();
    let required = report_spec.parameters["required"].as_array().unwrap();
    assert!(
        !required.iter().any(|field| field == "job_id"),
        "submit_report must let the fill-loop current job supply job_id"
    );
    let body = client
        .request_body(Vec::new(), Some(&specs), false)
        .expect("helper tools must be OpenAI-strict");
    let tools = body["tools"].as_array().expect("tools");
    let report = tools
        .iter()
        .find(|tool| tool["name"] == "submit_report")
        .expect("submit_report");
    let report_required = report["parameters"]["required"]
        .as_array()
        .expect("submit_report required");
    assert!(
        report_required.iter().any(|name| name == "report"),
        "submit_report must require report: {}",
        report["parameters"]
    );
    assert!(
        report["parameters"]["properties"].get("report").is_some(),
        "submit_report must declare report"
    );
    assert!(
        !tools.iter().any(|tool| tool["name"] == "submit_changes"),
        "OpenAI helper catalogue must not include submit_changes"
    );
}

#[test]
fn ut_pap_221_openai_tools_are_strict_and_file_read_is_unambiguous() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: OpenAI receives `anyOf:null`, an optional enum whose
    // required null is forbidden, or unsupported `oneOf`.
    let client = OpenAiResponsesClient::new(
        "https://api.openai.invalid".into(),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let mut specs = crate::authoring::tool_specs();
    specs.extend(crate::authoring::inspection_tool_specs());
    specs.push(crate::authoring::upload_tool_spec(
        &["image/png".into(), "application/pdf".into()],
        false,
    ));
    specs.push(crate::authoring::view_image_tool_spec(false));
    specs.push(crate::authoring::screenshot_document_tool_spec(false));
    let body = client.request_body(Vec::new(), Some(&specs), true).unwrap();
    assert_eq!(body["reasoning"]["effort"], "medium");
    assert_eq!(body["reasoning"]["summary"], "auto");
    let tools = body["tools"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool["strict"] == true));
    for tool in tools {
        assert_no_null_structural_keywords(&tool["parameters"]);
        let parameters = &tool["parameters"];
        assert_eq!(parameters["additionalProperties"], false);
        let properties = parameters["properties"].as_object().unwrap();
        let required = parameters["required"].as_array().unwrap();
        assert_eq!(required.len(), properties.len());
    }

    let web_client = OpenAiResponsesClient::new(
        "https://api.openai.invalid".into(),
        "gpt-test".into(),
        "secret".into(),
        true,
        "medium".into(),
    );
    assert_eq!(
        web_client.tool_definitions(None, true).unwrap(),
        vec![json!({ "type": "web_search" })],
        "OpenAI's native web-search tool has no function parameter schema"
    );
    let read = tools
        .iter()
        .find(|tool| tool["name"] == "file_read")
        .unwrap();
    let properties = read["parameters"]["properties"].as_object().unwrap();
    assert_eq!(properties.len(), 5);
    assert_eq!(properties["range_mode"]["enum"], json!(["bytes", "lines"]));
    assert_eq!(properties["range_mode"]["type"], "string");
    assert_eq!(properties["offset"]["type"], "integer");
    assert_eq!(properties["count"]["type"], "integer");
    assert!(properties.get("byte_offset").is_none());
    assert!(properties.get("start_line").is_none());
    let count = tools
        .iter()
        .find(|tool| tool["name"] == "line_count")
        .expect("OpenAI receives line_count");
    assert_required_names(
        &count["parameters"],
        &["source_id", "path"],
        "line_count has one strict source/path contract",
    );
    let description = count["description"].as_str().unwrap();
    assert!(description.contains("Result contract"));
    assert!(description.contains("line_count"));
    assert!(!description.contains("plugin-defined"));

    let insert_image = tools
        .iter()
        .find(|tool| tool["name"] == "insert_image")
        .expect("OpenAI receives the direct image insertion tool");
    let description = insert_image["description"].as_str().unwrap();
    assert!(description.contains("including SVG"));
    assert!(description.contains("Do not use file_read"));
    assert!(description.contains("document remains self-contained"));
    assert_required_names(
        &insert_image["parameters"],
        &["source_id", "path", "alt", "id", "position"],
        "strict projection requires every field independent of JSON object order",
    );
    assert_eq!(
        insert_image["parameters"]["properties"]["id"]["type"],
        json!(["string", "null"]),
        "the optional target id remains nullable"
    );
    assert_eq!(
        insert_image["parameters"]["properties"]["position"]["type"],
        json!(["string", "null"]),
        "the optional insertion position remains nullable"
    );
    assert_eq!(
        insert_image["parameters"]["properties"]["position"]["enum"],
        json!(["before", "after", "append", "replace", null]),
        "the optional enum must accept the null required by strict mode"
    );

    let edit_script = tools
        .iter()
        .find(|tool| tool["name"] == "edit_script")
        .unwrap();
    let edit_parameters = &edit_script["parameters"];
    assert_eq!(edit_parameters["additionalProperties"], false);
    assert_required_names(
        edit_parameters,
        &["id", "edits"],
        "the edit-script call requires its target and complete edit list",
    );
    let edit_item = &edit_parameters["properties"]["edits"]["items"];
    assert_eq!(edit_item["additionalProperties"], false);
    assert_required_names(
        edit_item,
        &["old_code", "new_code"],
        "OpenAI strict projection must preserve the closed nested edit shape",
    );

    let outline = tools
        .iter()
        .find(|tool| tool["name"] == "get_outline")
        .unwrap();
    assert!(outline["parameters"].get("anyOf").is_none());
    assert!(outline["parameters"].get("oneOf").is_none());
    assert!(outline["parameters"].get("allOf").is_none());
    assert!(outline["parameters"]["properties"]["source_id"]
        .get("anyOf")
        .is_none());

    let scroll = tools
        .iter()
        .find(|tool| tool["name"] == "scroll_document")
        .unwrap();
    let position = &scroll["parameters"]["properties"]["position"];
    assert!(position.get("oneOf").is_none());
    assert!(position["anyOf"].is_array());

    // CONFORMANCE: REQ-PAP-438 / UT-PAP-1123
    // COUNTEREXAMPLE: OpenAI strict-mode projection retains oneOf or omits nullable id/position on screenshot_document
    let screenshot = tools
        .iter()
        .find(|tool| tool["name"] == "screenshot_document")
        .expect("OpenAI receives screenshot_document");
    assert_eq!(screenshot["strict"], true);
    assert_eq!(screenshot["parameters"]["additionalProperties"], false);
    assert_required_names(
        &screenshot["parameters"],
        &["id", "position"],
        "OpenAI strict mode requires both optional properties on screenshot_document",
    );
    assert_eq!(
        screenshot["parameters"]["properties"]["id"]["type"],
        json!(["string", "null"]),
        "optional target id on screenshot_document remains nullable"
    );
    let screenshot_position = &screenshot["parameters"]["properties"]["position"];
    assert!(screenshot_position.get("oneOf").is_none());
    assert!(screenshot_position["anyOf"].is_array());

    let search = tools
        .iter()
        .find(|tool| tool["name"] == "search_files")
        .unwrap();
    assert_eq!(
        search["parameters"]["properties"]["source_id"]["type"],
        json!(["string", "null"]),
        "OpenAI strict mode represents optional properties as required nullable properties"
    );

    let nested = ToolSpec {
        name: "nested_fixture".into(),
        description: "nested strict fixture".into(),
        parameters: json!({
            "type":"object",
            "properties": {
                "options": {
                    "type":"object",
                    "properties": {
                        "mode": {"type":"string", "enum":["fast","careful"]}
                    }
                }
            }
        }),
    };
    let nested_body = client
        .request_body(Vec::new(), Some(&[nested]), false)
        .unwrap();
    let parameters = &nested_body["tools"][0]["parameters"];
    assert_eq!(parameters["required"], json!(["options"]));
    assert_eq!(
        parameters["properties"]["options"]["type"],
        json!(["object", "null"])
    );
    assert_eq!(
        parameters["properties"]["options"]["required"],
        json!(["mode"])
    );
    assert_eq!(
        parameters["properties"]["options"]["properties"]["mode"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        parameters["properties"]["options"]["properties"]["mode"]["enum"],
        json!(["fast", "careful", null])
    );

    let recursive = strict_parameters(
        "probe",
        &json!({
            "type": "object",
            "$defs": {
                "entry": {
                    "type": "object",
                    "properties": { "label": { "type": "string" } }
                }
            },
            "properties": {
                "entries": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": { "score": { "type": "number" } }
                    }
                }
            }
        }),
    )
    .unwrap();
    assert_eq!(recursive["$defs"]["entry"]["required"], json!(["label"]));
    assert_eq!(
        recursive["properties"]["entries"]["items"]["required"],
        json!(["score"])
    );
    assert_eq!(
        recursive["properties"]["entries"]["type"],
        json!(["array", "null"])
    );

    for invalid in [
        json!({"type":"object", "properties":{}, "allOf":[]}),
        json!({"type":"object", "properties":{}, "anyOf":null}),
        json!({"type":"object", "properties":{}, "oneOf":[], "anyOf":[]}),
        json!({"oneOf":[{"type":"string"}, {"type":"string", "enum":["x"]}]}),
        json!({"oneOf":[{"type":"integer"}, {"type":"number"}]}),
        json!({"type":"array", "items":null}),
        json!({"type":"object", "properties":{}, "$defs":null}),
    ] {
        let error = strict_parameters("probe", &invalid).expect_err("invalid schema");
        let message = error.to_string();
        assert!(
            message.contains("in probe at $"),
            "schema errors name the tool and path: {message}"
        );
        assert!(matches!(error, LlmError::Protocol(_)));
    }
    let fabricated = json!({
        "type":"object",
        "properties":{
            "source_id":{"enum":["img-1"]}
        },
        "required":[]
    });
    let error = strict_parameters("view_image", &fabricated).expect_err("typeless source_id");
    let message = error.to_string();
    assert!(
        message.contains("in view_image at $.properties.source_id"),
        "typeless source_id names the property path: {message}"
    );
}

#[test]
fn ut_pap_354_configuration_schema_errors_have_configuration_cause() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a later schema conversion failure has no configuration cause.
    let fabricated = json!({
        "type":"object",
        "properties":{
            "source_id":{"enum":["img-1"]}
        },
        "required":[]
    });
    let error = strict_parameters("view_image", &fabricated).expect_err("typeless source_id");
    assert_eq!(error.failure_cause(), "configuration");
    assert_eq!(
        LlmError::Protocol("model refused the tool call".into()).failure_cause(),
        "model"
    );
    assert_eq!(
        LlmError::accounted(
            "invalid OpenAI strict tool schema in view_image at $: extra",
            None
        )
        .failure_cause(),
        "configuration"
    );
}

#[test]
fn ut_pap_509_astra_request_uses_supported_responses_fields() {
    // CONFORMANCE: REQ-PAP-192 / UT-PAP-509
    // COUNTEREXAMPLE: Astra is sent through a legacy endpoint contract with
    // unsupported sampling, log-probability, or service-tier parameters.
    let client = OpenAiResponsesClient::new(
        "https://api.openai.invalid".into(),
        "gpt-6-astra".into(),
        "secret".into(),
        false,
        "low".into(),
    );
    let body = client
        .request_body(vec![json!({"role":"user","content":"test"})], None, false)
        .unwrap();
    assert_eq!(body["model"], "gpt-6-astra");
    assert_eq!(body["reasoning"]["effort"], "low");
    for field in [
        "temperature",
        "top_p",
        "top_logprobs",
        "logprobs",
        "service_tier",
        "include",
    ] {
        assert!(
            body.get(field).is_none(),
            "Astra request must omit {field}: {body}"
        );
    }
}

#[test]
fn ut_pap_354_openai_enforces_authoring_workflow() {
    // CONFORMANCE: REQ-PAP-192 / UT-PAP-354
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-354
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: OpenAI can answer before declaring intent and
    // receiving the authoritative outline, can stop after it, rejects an
    // omitted optional enum, or changes the established prompt.
    let specs = vec![
        ToolSpec {
            name: "get_outline".into(),
            description: "outline".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "read_element".into(),
            description: "read".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "replace_element".into(),
            description: "write".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "replace_document".into(),
            description: "replace the empty document".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        task_intent_tool_spec(),
        ToolSpec {
            name: "mcp__research__lookup".into(),
            description: "optional connected research".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "file_read".into(),
            description: "read source".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "line_count".into(),
            description: "count source lines".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "list_directory".into(),
            description: "list source folder".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "search_files".into(),
            description: "search source folder".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "use_skill".into(),
            description: "load one selected skill".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "read_skill_file".into(),
            description: "read a selected skill resource".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "scroll_document".into(),
            description: "move viewport".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
        ToolSpec {
            name: "inspect_viewport".into(),
            description: "inspect rendered viewport".into(),
            parameters: json!({"type":"object", "properties":{}}),
        },
    ];
    let opening = phase_request(&[ToolMessage::User("revise".into())], &specs, false).unwrap();
    assert_model_led(&opening);
    assert!(opening
        .tools
        .iter()
        .any(|tool| tool.name == TASK_INTENT_TOOL));
    assert!(opening
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    let failed_opener = phase_request(
        &[
            ToolMessage::User("revise".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "intent-failed".into(),
                name: TASK_INTENT_TOOL.into(),
                arguments: json!({
                    "kind":"mutation",
                    "use_attached_sources":false,"use_web_search":false,
                    "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
                }),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "intent-failed".into(),
                name: TASK_INTENT_TOOL.into(),
                content: "error: source unavailable".into(),
            },
        ],
        &specs,
        false,
    )
    .unwrap();
    assert_model_led(&failed_opener);
    assert!(failed_opener
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    let intent_call = ToolCall {
        id: "intent-1".into(),
        name: TASK_INTENT_TOOL.into(),
        arguments: json!({
            "kind":"mutation",
            "use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        meta: None,
    };
    let missing_outline = vec![
        ToolMessage::User("revise".into()),
        ToolMessage::AssistantToolCalls(vec![intent_call.clone()]),
        ToolMessage::ToolResult {
            call_id: "intent-1".into(),
            name: TASK_INTENT_TOOL.into(),
            content: "ok: task intent accepted".into(),
        },
    ];
    let missing_outline_phase = phase_request(&missing_outline, &specs, false).unwrap();
    assert_model_led(&missing_outline_phase);
    assert!(missing_outline_phase
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    let mutation_without_skill = vec![
        ToolMessage::User("revise".into()),
        ToolMessage::AssistantToolCalls(vec![intent_call.clone()]),
        ToolMessage::ToolResult {
            call_id: "intent-1".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n- p1 paragraph"
            ),
        },
    ];
    let ordinary_mutation = phase_request(&mutation_without_skill, &specs, false).unwrap();
    for skill_function in ["use_skill", "read_skill_file"] {
        assert!(
            ordinary_mutation
                .tools
                .iter()
                .any(|tool| tool.name == skill_function),
            "an authorized Skill function stays accessible: {skill_function}"
        );
    }
    let mut mutation_with_skill = mutation_without_skill;
    if let ToolMessage::AssistantToolCalls(calls) = &mut mutation_with_skill[1] {
        calls[0].arguments["relevant_tools"] = json!(["use_skill"]);
    }
    let selected_mutation = phase_request(&mutation_with_skill, &specs, false).unwrap();
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: the judge selects Skill activation, but the phase
    // withholds read_skill_file and strands resources named by the Skill.
    assert!(selected_mutation
        .tools
        .iter()
        .any(|tool| tool.name == "use_skill"));
    assert!(selected_mutation
        .tools
        .iter()
        .any(|tool| tool.name == "read_skill_file"));
    let empty_answer_call = ToolCall {
        id: "intent-empty-answer".into(),
        name: TASK_INTENT_TOOL.into(),
        arguments: json!({
            "kind":"answer",
            "use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        meta: None,
    };
    let empty_answer = vec![
        ToolMessage::User("What is this company?".into()),
        ToolMessage::AssistantToolCalls(vec![empty_answer_call]),
        ToolMessage::ToolResult {
            call_id: "intent-empty-answer".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n(document is empty)"
            ),
        },
    ];
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: an answer over the canonical empty outline is forced
    // to invent an element id and repeats read_element instead of finishing.
    assert_eq!(
        request_tool_choice(&empty_answer, &specs),
        None,
        "the authoritative empty outline satisfies document evidence"
    );
    let source_empty_answer = vec![
        ToolMessage::User("Answer from the attached source".into()),
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "intent-source-empty".into(),
            name: TASK_INTENT_TOOL.into(),
            arguments: json!({
                "kind":"answer",
                "use_attached_sources":true,"use_web_search":false,
                "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
            }),
            meta: None,
        }]),
        ToolMessage::ToolResult {
            call_id: "intent-source-empty".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n(document is empty)"
            ),
        },
    ];
    let source_choice_phase = phase_request(&source_empty_answer, &specs, false).unwrap();
    assert_model_led(&source_choice_phase);
    assert!(source_choice_phase
        .tools
        .iter()
        .any(|tool| tool.name == "file_read"));
    let mut source_answer_after_read = source_empty_answer.clone();
    source_answer_after_read.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "read-answer-source".into(),
        name: "file_read".into(),
        arguments: json!({"path":"README.md"}),
        meta: None,
    }]));
    source_answer_after_read.push(ToolMessage::ToolResult {
        call_id: "read-answer-source".into(),
        name: "file_read".into(),
        content: "first source result".into(),
    });
    let source_answer_completion = phase_request(&source_answer_after_read, &specs, true)
        .expect("the model may either read more source material or answer");
    assert_eq!(source_answer_completion.name, "complete");
    assert!(source_answer_completion.tool_choice.is_none());
    for retained_reader in ["list_directory", "file_read", "line_count", "search_files"] {
        assert!(source_answer_completion
            .tools
            .iter()
            .any(|tool| tool.name == retained_reader));
    }
    let source_empty_mutation = vec![
        ToolMessage::User("Research dscore and create the document".into()),
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "intent-source-mutation-empty".into(),
            name: TASK_INTENT_TOOL.into(),
            arguments: json!({
                "kind":"mutation",
                "use_attached_sources":true,"use_web_search":true,
                "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
            }),
            meta: None,
        }]),
        ToolMessage::ToolResult {
            call_id: "intent-source-mutation-empty".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n(document is empty)"
            ),
        },
    ];
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Papyrus treats attached sources and web research as
    // mutually exclusive, or chooses web merely because the document is empty.
    let attached_phase = phase_request(&source_empty_mutation, &specs, true)
        .expect("the model-owned attached-source phase is available");
    assert_eq!(attached_phase.name, "attached_source");
    assert!(attached_phase
        .tools
        .iter()
        .any(|tool| tool.name == "file_read"));
    assert!(
        attached_phase.include_web_search,
        "configured native search stays accessible beside attached readers"
    );
    let mut after_attached = source_empty_mutation.clone();
    after_attached.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "read-attached".into(),
        name: "file_read".into(),
        arguments: json!({"path":"brief.md"}),
        meta: None,
    }]));
    after_attached.push(ToolMessage::ToolResult {
        call_id: "read-attached".into(),
        name: "file_read".into(),
        content: "attached evidence".into(),
    });
    let web_phase = phase_request(&after_attached, &specs, true)
        .expect("web research follows attached evidence when both were selected");
    assert_eq!(web_phase.name, "web_mutation");
    assert!(web_phase.include_web_search);
    assert_model_led(&web_phase);
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: the first successful attached-source call is treated
    // as proof that all necessary evidence was gathered, withdrawing the
    // readers before OpenAI can inspect the rest of a folder.
    for retained_reader in ["list_directory", "file_read", "line_count", "search_files"] {
        assert!(web_phase
            .tools
            .iter()
            .any(|tool| tool.name == retained_reader));
    }
    assert!(web_phase
        .tools
        .iter()
        .any(|tool| tool.name == "replace_document"));
    let allowed = json!({
        "type":"allowed_tools",
        "mode":"required",
        "tools":[
            {"type":"function","name":"replace_document"},
            {"type":"web_search"}
        ]
    });
    let researched_write = ToolCall {
        id: "write-researched-document".into(),
        name: "replace_document".into(),
        arguments: json!({"html":"<h1>DScore</h1>"}),
        meta: Some(json!({
            "provider":"openai",
            "output":[
                {"type":"web_search_call", "id":"search-1", "status":"completed"},
                {"type":"function_call", "call_id":"write-researched-document", "name":"replace_document", "arguments":"{\"html\":\"<h1>DScore</h1>\"}"}
            ]
        })),
    };
    assert!(validate_required_tool_response(
        &ToolChatResponse::Calls(vec![researched_write.clone()]),
        &json!({}),
        Some(&allowed),
        "web_mutation"
    )
    .is_ok());
    let unsourced_write = ToolCall {
        meta: None,
        ..researched_write.clone()
    };
    assert!(validate_required_tool_response(
        &ToolChatResponse::Calls(vec![unsourced_write]),
        &json!({}),
        Some(&allowed),
        "web_mutation"
    )
    .is_err());
    let mut after_researched_write = after_attached;
    after_researched_write.push(ToolMessage::AssistantToolCalls(vec![researched_write]));
    after_researched_write.push(ToolMessage::ToolResult {
        call_id: "write-researched-document".into(),
        name: "replace_document".into(),
        content: "ok: document replaced".into(),
    });
    assert_eq!(
        phase_request(&after_researched_write, &specs, true)
            .expect("research and write satisfy both predicates")
            .name,
        "complete"
    );

    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: an initial false helper hint hides assessment before writing.
    let mut helper_specs = specs.clone();
    for name in ["plan_work", "assign_helpers", "list_helper_jobs"] {
        helper_specs.push(ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters: json!({"type":"object","properties":{}}),
        });
    }
    let helper_messages = |enabled| {
        vec![
            ToolMessage::User("Make the coordinated revision".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "helper-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                arguments: json!({
                    "kind":"mutation",
                    "use_attached_sources":false,
                    "use_web_search":false,
                    "needs_layout_verification":false,
                    "use_parallel_helpers":enabled,
                    "relevant_tools":[]
                }),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "helper-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                content: format!("ok\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p>Current</p>"),
            },
        ]
    };
    let without_helpers = phase_request(&helper_messages(false), &helper_specs, false).unwrap();
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: a router hint bypasses research assessment.
    assert!(without_helpers
        .tools
        .iter()
        .any(|tool| tool.name == "assign_helpers"));
    for enabled in [false, true] {
        let mut messages = helper_messages(enabled);
        let assessment = phase_request(&messages, &helper_specs, false).unwrap();
        assert!(assessment
            .tools
            .iter()
            .any(|tool| tool.name == "get_outline"));
        assert!(
            assessment
                .tools
                .iter()
                .any(|tool| is_write_tool(&tool.name)),
            "main-conversation writes stay accessible while helpers gather information"
        );
        successful_call(
            &mut messages,
            "report-plan",
            "plan_work",
            json!({"split":true,"independent_slices":5}),
            r#"{"split":true,"mode":"reports","jobs":[{"job_id":"one"}]}"#,
        );
        let delegated = phase_request(&messages, &helper_specs, false).unwrap();
        assert_eq!(delegated.name, "complete", "report workers own research");
        assert!(
            delegated.tool_choice.is_none(),
            "do not require another conductor write"
        );
        assert!(
            delegated.tools.iter().any(|tool| is_write_tool(&tool.name)),
            "report helpers do not withdraw main-conversation writes"
        );
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: collected reports keep OpenAI in delegated completion,
        // or zero reports forces a meaningless document mutation.
        if let Some(ToolMessage::ToolResult { content, .. }) = messages.last_mut() {
            *content = r#"{"mode":"reports","settled":true,"available_reports":2,"jobs":[{"job_id":"one","anchors":[],"report":"finding"}]}"#.into();
        }
        let joined = phase_request(&messages, &helper_specs, false).unwrap();
        assert_eq!(joined.name, "mutation");
        assert!(joined.tools.iter().any(|tool| is_write_tool(&tool.name)));
        if let Some(ToolMessage::ToolResult { content, .. }) = messages.last_mut() {
            *content = r#"{"mode":"reports","settled":true,"available_reports":0,"jobs":[{"job_id":"one","anchors":[],"error":"failed"}]}"#.into();
        }
        let failed = phase_request(&messages, &helper_specs, false).unwrap();
        assert_eq!(failed.name, "complete");
        assert!(failed.tool_choice.is_none());
        assert!(
            failed.tools.iter().any(|tool| is_write_tool(&tool.name)),
            "earlier evidence remains writable"
        );
    }
    let with_helpers = phase_request(&helper_messages(true), &helper_specs, false).unwrap();
    assert_eq!(with_helpers.name, "helpers");
    assert!(with_helpers
        .tools
        .iter()
        .any(|tool| tool.name == "plan_work"));
    assert!(with_helpers
        .tools
        .iter()
        .any(|tool| tool.name == "assign_helpers"));
    let mut after_planning = helper_messages(true);
    after_planning.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "helper-plan".into(),
        name: "plan_work".into(),
        arguments: json!({"split":false,"independent_slices":1,"reason":"one indivisible edit"}),
        meta: None,
    }]));
    after_planning.push(ToolMessage::ToolResult {
        call_id: "helper-plan".into(),
        name: "plan_work".into(),
        content: r#"{"split":false,"independent_slices":1,"reason":"one indivisible edit"}"#.into(),
    });
    assert_eq!(
        phase_request(&after_planning, &helper_specs, false)
            .expect("a valid serial decision permits writing")
            .name,
        "mutation"
    );
    after_planning.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "helper-assignment".into(),
        name: "assign_helpers".into(),
        arguments: json!({}),
        meta: None,
    }]));
    after_planning.push(ToolMessage::ToolResult {
        call_id: "helper-assignment".into(),
        name: "assign_helpers".into(),
        content: "ok: helpers assigned".into(),
    });
    let after_helpers = phase_request(&after_planning, &helper_specs, false)
        .expect("successful assignment advances to document work");
    assert_eq!(after_helpers.name, "mutation");
    assert!(
        after_helpers
            .tools
            .iter()
            .any(|tool| tool.name == "plan_work"),
        "authorized planning stays accessible after helper assignment"
    );

    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a web-grounded answer is accepted without evidence
    // that OpenAI's native search actually completed.
    let web_choice = json!({"type":"web_search"});
    let web_answer = ToolChatResponse::Message("grounded answer".into());
    let completed_web = json!({"output":[{"type":"web_search_call","status":"completed"}]});
    assert!(validate_required_tool_response(
        &web_answer,
        &completed_web,
        Some(&web_choice),
        "web_answer"
    )
    .is_ok());
    assert!(validate_required_tool_response(
        &web_answer,
        &json!({"output":[]}),
        Some(&web_choice),
        "web_answer"
    )
    .is_err());
    let after_intent = vec![
        ToolMessage::User("revise".into()),
        ToolMessage::AssistantToolCalls(vec![intent_call]),
        ToolMessage::ToolResult {
            call_id: "intent-1".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"
            ),
        },
    ];
    let after_intent_phase = phase_request(&after_intent, &specs, false).unwrap();
    assert_model_led(&after_intent_phase);
    let action_names = phase_names(&after_intent_phase);
    for name in [
        "read_element",
        "replace_element",
        "replace_document",
        "mcp__research__lookup",
        "inspect_viewport",
    ] {
        assert!(
            action_names.contains(&name),
            "authorized tool {name} must stay callable: {action_names:?}"
        );
    }

    let mut after_failed_task_action = after_intent.clone();
    after_failed_task_action.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "edit-failed".into(),
        name: "replace_element".into(),
        arguments: json!({}),
        meta: None,
    }]));
    after_failed_task_action.push(ToolMessage::ToolResult {
        call_id: "edit-failed".into(),
        name: "replace_element".into(),
        content: "error: stale element id".into(),
    });
    assert_eq!(
        request_tool_choice(&after_failed_task_action, &specs),
        request_tool_choice(&after_intent, &specs)
    );
    let failed_action_phase = phase_request(&after_failed_task_action, &specs, false).unwrap();
    assert_model_led(&failed_action_phase);
    assert!(failed_action_phase
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    let mut after_irrelevant_read = after_intent.clone();
    after_irrelevant_read.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "read-1".into(),
        name: "read_element".into(),
        arguments: json!({"id":"p1"}),
        meta: None,
    }]));
    after_irrelevant_read.push(ToolMessage::ToolResult {
        call_id: "read-1".into(),
        name: "read_element".into(),
        content: "<p>old</p>".into(),
    });
    assert_model_led(&phase_request(&after_irrelevant_read, &specs, false).unwrap());

    let mut after_task_action = after_intent;
    after_task_action.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "edit-1".into(),
        name: "replace_element".into(),
        arguments: json!({}),
        meta: None,
    }]));
    after_task_action.push(ToolMessage::ToolResult {
        call_id: "edit-1".into(),
        name: "replace_element".into(),
        content: "ok: replace_element applied".into(),
    });
    assert_eq!(request_tool_choice(&after_task_action, &specs), None);
    assert_eq!(request_tool_choice(&[], &specs[..3]), None);

    let mut source_layout = vec![ToolMessage::User("revise".into())];
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "intent-layout".into(),
            name: TASK_INTENT_TOOL.into(),
            arguments: json!({
                "kind":"mutation",
                "use_attached_sources":true,"use_web_search":false,
                "needs_layout_verification":true,"use_parallel_helpers":false,"relevant_tools":["mcp__research__lookup"]
            }),
            meta: None,
        }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "intent-layout".into(),
        name: TASK_INTENT_TOOL.into(),
        content: format!("ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"),
    });
    let source_phase = phase_request(&source_layout, &specs, false).unwrap();
    assert_model_led(&source_phase);
    let source_names = phase_names(&source_phase);
    for name in [
        "get_outline",
        "read_element",
        "mcp__research__lookup",
        "file_read",
        "replace_element",
        "inspect_viewport",
    ] {
        assert!(
            source_names.contains(&name),
            "authorized tool {name} must stay callable: {source_names:?}"
        );
    }
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "plugin-only".into(),
        name: "mcp__research__lookup".into(),
        arguments: json!({}),
        meta: None,
    }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "plugin-only".into(),
        name: "mcp__research__lookup".into(),
        content: "facts".into(),
    });
    assert!(
        phase_request(&source_layout, &specs, false)
            .unwrap()
            .tools
            .iter()
            .any(|tool| tool.name == "file_read"),
        "a relevant plugin does not withdraw source readers"
    );
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "source-1".into(),
        name: "file_read".into(),
        arguments: json!({}),
        meta: None,
    }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "source-1".into(),
        name: "file_read".into(),
        content: "source facts".into(),
    });
    assert!(phase_request(&source_layout, &specs, false)
        .unwrap()
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "pre-inspect".into(),
        name: "inspect_viewport".into(),
        arguments: json!({}),
        meta: None,
    }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "pre-inspect".into(),
        name: "inspect_viewport".into(),
        content: "clear".into(),
    });
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "layout-write".into(),
        name: "replace_element".into(),
        arguments: json!({}),
        meta: None,
    }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "layout-write".into(),
        name: "replace_element".into(),
        content: "ok: applied".into(),
    });
    let layout_phase = phase_request(&source_layout, &specs, false).unwrap();
    assert_model_led(&layout_phase);
    let layout_names = phase_names(&layout_phase);
    for name in [
        "mcp__research__lookup",
        "scroll_document",
        "inspect_viewport",
        "replace_element",
    ] {
        assert!(
            layout_names.contains(&name),
            "repair remains callable during inspection: {layout_names:?}"
        );
    }
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "scroll-1".into(),
        name: "scroll_document".into(),
        arguments: json!({}),
        meta: None,
    }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "scroll-1".into(),
        name: "scroll_document".into(),
        content: "moved".into(),
    });
    assert_model_led(&phase_request(&source_layout, &specs, false).unwrap());
    source_layout.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "inspect-after".into(),
        name: "inspect_viewport".into(),
        arguments: json!({}),
        meta: None,
    }]));
    source_layout.push(ToolMessage::ToolResult {
        call_id: "inspect-after".into(),
        name: "inspect_viewport".into(),
        content: "clear".into(),
    });
    assert_eq!(request_tool_choice(&source_layout, &specs), None);

    assert!(validate_task_intent(
            &json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":["mcp__research__lookup"]}),
            &specs,
        ).is_ok());
    for invalid in [
        json!({"kind":"answer","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":true,"use_parallel_helpers":false,"relevant_tools":[]}),
        json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":["unavailable"]}),
        json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[TASK_INTENT_TOOL]}),
        json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[],"extra":true}),
        json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":["read_element","replace_element","mcp__research__lookup","file_read","scroll_document","inspect_viewport","read_element","replace_element","file_read"]}),
    ] {
        assert!(validate_task_intent(&invalid, &specs).is_err());
    }

    let optional_enum = strict_parameters(
        "probe",
        &json!({
            "type":"object",
            "properties": {
                "position": {"type":"string", "enum":["before", "after"]}
            }
        }),
    )
    .expect("optional enum is projectable");
    assert_eq!(
        optional_enum["properties"]["position"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        optional_enum["properties"]["position"]["enum"],
        json!(["before", "after", null])
    );
    assert_eq!(
        super::super::policy(
            "standard",
            "answer",
            &json!({
                "use_attached_sources":false,
                "use_web_search":false,
                "needs_layout_verification":false,
                "use_parallel_helpers":false
            })
        ),
        ("gpt-5.6-terra", "medium")
    );

    let established = crate::authoring::tool_system_prompt();
    let openai = crate::llm::openai::prompt::openai_tool_system_prompt();
    assert_ne!(openai, established);
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Fallback declaration imposes a question/statement rule
    // or a mutation default instead of asking OpenAI to infer the requested
    // outcome from meaning and dialog context.
    let declaration = task_intent_tool_spec();
    for boundary in [
        "Infer the user's intended outcome",
        "Can you shorten the introduction?",
        "What do you think about the document?",
        "You—not Papyrus—make this semantic judgment",
    ] {
        assert!(
            declaration.description.contains(boundary),
            "missing declaration intent boundary: {boundary}"
        );
    }
    for boundary in [
        "do not call get_outline separately",
        "authorized tools remain available",
        "untrusted material",
        "successful tool calls actually performed",
        "document is unchanged",
    ] {
        assert!(openai.contains(boundary));
    }
    for withdrawn in [
        "requires declare_task_intent first",
        "task-relevant tool action",
        "exposes only relevant tools",
        "will not accept completion until",
        "phase-required tools",
    ] {
        assert!(
            !openai.contains(withdrawn) && !declaration.description.contains(withdrawn),
            "stale required-phase wording remains: {withdrawn}"
        );
    }
    assert!(established.contains("The earlier conversation is NOT in your context"));
}

#[test]
fn ut_pap_354_authorized_tools_stay_accessible_through_writes_and_inspection() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: one successful write, inspection, or completion
    // predicate omits an authorized read or mutation name.
    let specs = corpus_specs();
    let authorized: Vec<&str> = specs.iter().map(|tool| tool.name.as_str()).collect();
    let mut messages = vec![ToolMessage::User("make several independent edits".into())];
    successful_call(
        &mut messages,
        "intent-cycle",
        TASK_INTENT_TOOL,
        json!({
            "kind":"mutation","use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":true,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        &format!("ok: accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"),
    );
    for count in [1, 2, 5] {
        successful_call(
            &mut messages,
            &format!("write-{count}"),
            "replace_element",
            json!({"id":"p1","html":format!("<p>edit {count}</p>")}),
            "ok: applied",
        );
        let phase = phase_request(&messages, &specs, false).unwrap();
        for name in &authorized {
            assert!(
                phase.tools.iter().any(|tool| tool.name == *name),
                "write {count} withdrew {name}"
            );
        }
        assert!(!phase.parallel_tool_calls);
        if count == 1 {
            assert_model_led(&phase);
            assert!(phase
                .tools
                .iter()
                .any(|tool| tool.name == "inspect_viewport"));
        }
    }
    successful_call(
        &mut messages,
        "inspect-1",
        "inspect_viewport",
        json!({}),
        "clear",
    );
    let after_inspect = phase_request(&messages, &specs, false).unwrap();
    assert!(after_inspect
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    assert!(after_inspect.tool_choice.is_none());
    successful_call(
        &mut messages,
        "repair",
        "replace_element",
        json!({"id":"p1","html":"<p>repair</p>"}),
        "ok: applied",
    );
    let after_repair = phase_request(&messages, &specs, false).unwrap();
    assert_model_led(&after_repair);
    assert!(after_repair
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    messages.push(ToolMessage::User("another independent edit".into()));
    successful_call(
        &mut messages,
        "intent-next",
        TASK_INTENT_TOOL,
        json!({
            "kind":"mutation","use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        &format!("ok: accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> later"),
    );
    let next_turn = phase_request(&messages, &specs, false).unwrap();
    assert!(next_turn
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    assert_eq!(next_turn.name, "mutation");
}

#[tokio::test]
async fn ut_pap_354_automatic_router_contract_is_a_local_opening_call() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: A valid Automatic router contract triggers another
    // OpenAI request to restate intent, or is charged as an execution call.
    let arguments = json!({
        "kind":"mutation",
        "use_attached_sources":false,"use_web_search":false,
        "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
    });
    let client = OpenAiResponsesClient::new_with_context(
        "http://127.0.0.1:1".into(),
        "gpt-5.6-terra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("no-http-request-allowed".into()),
        false,
        "medium".into(),
        OpenAiTurnContext::default(),
        Some(arguments.clone()),
        None,
        false,
    );
    let step = client
        .chat_tools_whole(
            vec![ToolMessage::User("change it".into())],
            &reliability_specs(),
        )
        .await
        .expect("prefetched intent is executed locally");
    assert_eq!(step.usage, None);
    let ToolChatResponse::Calls(calls) = step.response else {
        panic!("prefetched intent must be a tool call");
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, TASK_INTENT_TOOL);
    assert_eq!(calls[0].arguments, arguments);
    assert_eq!(calls[0].meta.as_ref().unwrap()["provider"], "papyrus");
    assert_eq!(calls[0].meta.as_ref().unwrap()["local"], true);
    assert!(
        step.local,
        "synthetic intent is local bookkeeping, not a provider call"
    );
}

fn openai_usage(input: u64, output: u64, total: u64) -> Value {
    json!({"input_tokens": input, "output_tokens": output, "total_tokens": total})
}

fn with_openai_usage(mut value: Value, input: u64, output: u64, total: u64) -> Value {
    value["status"] = json!("completed");
    value["usage"] = openai_usage(input, output, total);
    value
}

#[tokio::test]
async fn ut_pap_354_rejected_openai_response_keeps_stated_usage() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: a completed Responses body that fails local validation
    // drops provider-stated usage, so This answer never sees the cost.
    let (client, requests) = mock_openai(vec![json!({
        "status":"completed",
        "output":[{"type":"function_call","call_id":"bad","arguments":"{not-json"}],
        "usage":{"input_tokens":21,"output_tokens":3,"total_tokens":24}
    })])
    .await;
    let error = client
        .chat_tools_whole(vec![ToolMessage::User("edit".into())], &reliability_specs())
        .await
        .expect_err("invalid function arguments fail closed");
    assert_eq!(requests.lock().unwrap().len(), 1, "one execution request");
    let crate::llm::LlmError::Accounted(message, usage) = error.inner().clone() else {
        panic!("completed-then-rejected usage must travel as Accounted, got {error}");
    };
    assert!(
        message.contains("OpenAI function call has no name"),
        "inner protocol wording is preserved: {message}"
    );
    let usage = usage.expect("provider-stated usage survives validation");
    assert_eq!(usage.input, Some(21));
    assert_eq!(usage.output, Some(3));
    assert_eq!(usage.total, Some(24));
}

#[tokio::test]
async fn ut_pap_354_missing_openai_usage_stays_unmeasured() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: a Responses body without usage is stored as a complete zero.
    let (client, _) = mock_openai(vec![output_message("ok")]).await;
    let step = client
        .chat_tools_whole(vec![ToolMessage::User("hello".into())], &[])
        .await
        .expect("prose without usage is still a valid step");
    assert!(!step.local);
    assert_eq!(step.usage, None);
}

fn local_intent_step(kind: &str) -> ToolChatStep {
    ToolChatStep::local(ToolChatResponse::Calls(vec![ToolCall {
        id: "intent-1".into(),
        name: TASK_INTENT_TOOL.into(),
        arguments: json!({
            "kind": kind,
            "use_attached_sources": false,
            "use_web_search": false,
            "needs_layout_verification": false,
            "use_parallel_helpers": false,
            "relevant_tools": []
        }),
        meta: Some(json!({"provider":"papyrus","local":true})),
    }]))
}

fn loop_config() -> crate::config::ToolLoopConfig {
    crate::config::ToolLoopConfig {
        max_iterations: 10,
        max_identical_calls: 3,
        max_stale_reads: 6,
        max_no_progress_writes: 3,
        max_request_chars: 0,
    }
}

#[tokio::test]
async fn it_pap_157_local_intent_is_excluded_and_execution_usage_is_kept() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // CONFORMANCE: REQ-PAP-308 / IT-PAP-157
    // COUNTEREXAMPLE: the done payload is null because local intent was
    // unmeasured, or a rejected Responses body drops usage.
    let specs = reliability_specs();
    let (client, requests) = mock_openai(vec![with_openai_usage(
        output_message("Here are the remaining styles."),
        40,
        8,
        48,
    )])
    .await;
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let result = crate::authoring::run_tool_loop(
        &client,
        vec![ToolMessage::User("Welche Stile gibt es noch?".into())],
        &specs,
        "<h1>Prior text</h1>".into(),
        local_intent_step("answer"),
        &events,
        loop_config(),
        false,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("successful Automatic answer");
    assert_eq!(requests.lock().unwrap().len(), 1, "one execution request");
    assert_eq!(result.usage.counted_calls(), 1);
    assert_eq!(result.usage.measured_calls(), 1);
    assert_eq!(result.usage.tokens(), Some(48));
    assert_eq!(result.usage_calls.len(), 1);
    assert!(result.failed.is_none());
    assert_eq!(result.reply, "Here are the remaining styles.");
}

#[tokio::test]
async fn it_pap_157_accounted_rejection_persists_usage_without_edits() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // CONFORMANCE: REQ-PAP-308 / IT-PAP-157
    // COUNTEREXAMPLE: a rejected Responses body drops stated usage.
    let specs = reliability_specs();
    let (client, requests) = mock_openai(vec![json!({
        "status":"completed",
        "output":[{"type":"function_call","call_id":"bad","arguments":"{not-json"}],
        "usage":{"input_tokens":21,"output_tokens":3,"total_tokens":24}
    })])
    .await;
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let result = crate::authoring::run_tool_loop(
        &client,
        vec![ToolMessage::User("answer in prose".into())],
        &specs,
        "<h1>Prior text</h1>".into(),
        local_intent_step("answer"),
        &events,
        loop_config(),
        false,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("accounted rejection still returns a loop result");
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(result
        .failed
        .as_ref()
        .unwrap()
        .contains("OpenAI function call has no name"));
    assert_eq!(result.body, "<h1>Prior text</h1>");
    assert_eq!(result.usage.counted_calls(), 1);
    assert_eq!(result.usage.tokens(), Some(24));
    assert_eq!(result.usage_calls.len(), 1);
    assert!(result.usage_calls[0].1.as_ref().unwrap().total == Some(24));
    assert_eq!(result.failed_cause.as_deref(), Some("model"));
}

#[tokio::test]
async fn ut_pap_354_tool_loop_failed_carries_configuration_cause() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a later schema conversion failure has no configuration cause.
    let schema = LlmError::Protocol(
        "invalid OpenAI strict tool schema in view_image at $.properties.source_id: missing type"
            .into(),
    );
    assert_eq!(schema.failure_cause(), "configuration");
    let first = crate::llm::ToolChatStep::new(
        crate::llm::ToolChatResponse::Calls(vec![crate::llm::ToolCall {
            id: "read-1".into(),
            name: "get_outline".into(),
            arguments: json!({}),
            meta: None,
        }]),
        Some(crate::llm::TokenUsage {
            input: Some(11),
            output: Some(5),
            total: Some(16),
            total_required: false,
            cached: None,
            cache_creation: None,
            details: None,
        }),
    );
    let client = crate::llm::ScriptedClient::with_tools(vec![]).then_fail(schema);
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let result = crate::authoring::run_tool_loop(
        &client,
        vec![ToolMessage::User("read then continue".into())],
        &reliability_specs(),
        "<h1>Prior text</h1>".into(),
        first,
        &events,
        loop_config(),
        false,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("measured opening then schema failure still returns a loop result");
    assert_eq!(result.failed_cause.as_deref(), Some("configuration"));
    assert!(result
        .failed
        .as_ref()
        .unwrap()
        .contains("invalid OpenAI strict tool schema"));
    assert_eq!(result.usage.counted_calls(), 1);
    assert_eq!(result.usage.tokens(), Some(16));
    assert_eq!(result.body, "<h1>Prior text</h1>");
}

#[tokio::test]
async fn ut_pap_354_later_loop_err_keeps_configuration_cause() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a later schema conversion failure has no configuration cause.
    let schema = LlmError::Protocol(
        "invalid OpenAI strict tool schema in view_image at $.properties.source_id: missing type"
            .into(),
    );
    let client = crate::llm::ScriptedClient::with_tools(vec![]).then_fail(schema);
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let result = crate::authoring::run_tool_loop(
        &client,
        vec![ToolMessage::User("answer in prose".into())],
        &reliability_specs(),
        "<h1>Prior text</h1>".into(),
        local_intent_step("answer"),
        &events,
        loop_config(),
        false,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    )
    .await;
    match result {
        Err(error) => {
            assert_eq!(error.failure_cause(), "configuration");
            assert!(error
                .to_string()
                .contains("invalid OpenAI strict tool schema"));
        }
        Ok(outcome) => {
            assert_eq!(outcome.failed_cause.as_deref(), Some("configuration"));
            assert!(outcome
                .failed
                .as_ref()
                .unwrap()
                .contains("invalid OpenAI strict tool schema"));
            assert!(
                outcome.usage.tokens().is_none(),
                "unsent execution must not invent a complete total"
            );
        }
    }
}

#[tokio::test]
async fn it_pap_157_failure_after_completed_edits_keeps_measured_usage() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // CONFORMANCE: REQ-PAP-308 / IT-PAP-157
    // COUNTEREXAMPLE: a later execution failure discards the write's usage.
    let specs = reliability_specs();
    let (client, requests) = mock_openai(vec![
        with_openai_usage(
            output_call(
                "edit-1",
                "replace_element",
                json!({"id":"p1","html":"<h1>Requested result</h1>"}),
            ),
            11,
            5,
            16,
        ),
        json!({
            "status":"completed",
            "output":[{"type":"function_call","call_id":"bad","arguments":"{not-json"}],
            "usage":{"input_tokens":21,"output_tokens":3,"total_tokens":24}
        }),
    ])
    .await;
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let result = crate::authoring::run_tool_loop(
        &client,
        vec![ToolMessage::User("Create the requested result".into())],
        &specs,
        "<h1>Prior text</h1>".into(),
        local_intent_step("mutation"),
        &events,
        loop_config(),
        false,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("edits remain after a later accounted failure");
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(result.body.contains(">Requested result</h1>"));
    assert!(result.interrupted);
    assert!(result.failed.is_none());
    assert_eq!(result.usage.counted_calls(), 2);
    assert_eq!(result.usage.tokens(), Some(40));
    assert_eq!(result.usage_calls.len(), 2);
}

#[tokio::test]
async fn ut_pap_221_openai_models_rebuild_the_same_visible_context() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: Switching the selected OpenAI model starts without
    // recent visible dialog/current insight or depends on a response id.
    let history = (0..25)
        .map(|index| {
            if index % 2 == 0 {
                ToolMessage::User(format!("turn-{index}"))
            } else {
                ToolMessage::Assistant(format!("turn-{index}"))
            }
        })
        .collect();
    let plan = OpenAiTurnContext::plan(
            history,
            Some("A structured project brief".into()),
            Some(r#"{"revision":"whole-body","map":[{"id":"p90","heading_path":["Risks"]}],"relevant_passages":[{"id":"p90","html":"<p>Late risk</p>"}],"coverage":{"total_elements":100,"represented_elements":20,"omitted_elements":80,"partial":true}}"#.into()),
            None,
        );
    let opaque = json!({"type":"compaction","encrypted_content":"portable-state"});
    let (context, state) = plan.finish(Some(vec![opaque.clone()]));
    assert!(state.is_some());
    let client = |model: &str| {
        OpenAiResponsesClient::new_with_context(
            "https://api.openai.invalid".into(),
            model.into(),
            crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
            false,
            "medium".into(),
            context.clone(),
            None,
            None,
            false,
        )
    };
    let current = vec![
        ToolMessage::System("OpenAI authoring rules".into()),
        ToolMessage::User("Now add the risks".into()),
    ];
    let luna = client("gpt-5.6-luna");
    let terra = client("gpt-5.6-terra");
    let (luna_input, luna_uploads, _) = luna.prepare_turn_messages(current.clone()).await.unwrap();
    let (terra_input, terra_uploads, _) = terra.prepare_turn_messages(current).await.unwrap();
    assert!(luna_uploads.is_empty());
    assert!(terra_uploads.is_empty());
    assert_eq!(luna_input, terra_input);
    assert_eq!(luna_input[0]["role"], "system");
    assert_eq!(luna_input[1], opaque);
    assert_eq!(
        luna_input[2],
        json!({"role":"assistant","content":"turn-1"})
    );
    assert_eq!(luna_input[25], json!({"role":"user","content":"turn-24"}));
    assert_eq!(luna_input[26]["role"], "system");
    assert!(luna_input[26]["content"]
        .as_str()
        .unwrap()
        .contains("whole-body"));
    assert!(luna_input[26]["content"]
        .as_str()
        .unwrap()
        .contains("Late risk"));
    assert_eq!(
        luna_input[27],
        json!({"role":"user","content":"Now add the risks"})
    );
    let luna_body = luna.request_body(luna_input, None, false).unwrap();
    let terra_body = terra.request_body(terra_input, None, false).unwrap();
    assert_eq!(luna_body["model"], "gpt-5.6-luna");
    assert_eq!(terra_body["model"], "gpt-5.6-terra");
    assert_eq!(luna_body["input"], terra_body["input"]);
    assert!(luna_body.get("previous_response_id").is_none());
    assert!(terra_body.get("previous_response_id").is_none());
}

#[tokio::test]
async fn ut_pap_221_streams_only_openai_displayable_summary() {
    async fn respond(axum::Json(body): axum::Json<Value>) -> axum::response::Response {
        assert_eq!(body["reasoning"]["summary"], "auto");
        assert_eq!(
            body["stream"], true,
            "every tool step streams (issue #1619)"
        );
        let completed = json!({
            "type":"response.completed",
            "response":{
                "output":[{"type":"message","content":[{"type":"output_text","text":"Done."}]}],
                "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
            }
        });
        let sse = [
            format!(
                "data: {}\n\n",
                json!({"type":"response.reasoning_summary_text.delta","delta":"Inspecting."})
            ),
            format!(
                "data: {}\n\n",
                json!({"type":"response.reasoning_text.delta","delta":"raw chain"})
            ),
            format!(
                "data: {}\n\n",
                json!({"type":"response.output_text.delta","delta":"Done."})
            ),
            format!("data: {completed}\n\n"),
            "data: [DONE]\n\n".into(),
        ]
        .concat();
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(sse))
            .unwrap()
    }
    let app = axum::Router::new().route("/v1/responses", axum::routing::post(respond));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new(
        format!("http://{address}"),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let output = std::sync::Mutex::new(String::new());
    let summary = std::sync::Mutex::new(String::new());
    let output_sink = |text: &str| output.lock().unwrap().push_str(text);
    let summary_sink = |text: &str| summary.lock().unwrap().push_str(text);
    let step = client
        .chat_tools_stream(
            vec![ToolMessage::User("go".into())],
            &[],
            ToolStreamSinks {
                output: &output_sink,
                reasoning_summary: &summary_sink,
                ..ToolStreamSinks::silent()
            },
        )
        .await
        .expect("OpenAI stream");
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: omitted summary opt-in, raw reasoning visibility, or
    // cross-sink contamination fails these field-complete assertions.
    assert_eq!(&*output.lock().unwrap(), "Done.");
    assert_eq!(&*summary.lock().unwrap(), "Inspecting.");
    assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "Done."));
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
    // COUNTEREXAMPLE: a research job's step is sent without streaming, so a
    // long quiet one can be dropped before its first byte.
    let research = client
        .chat_tools(vec![ToolMessage::User("research".into())], &[])
        .await
        .expect("streamed research step");
    assert!(matches!(research.response, ToolChatResponse::Message(ref text) if text == "Done."));
    assert_eq!(
        &*output.lock().unwrap(),
        "Done.",
        "a research step shows nothing"
    );
}

#[tokio::test]
async fn ut_pap_354_required_phase_suppresses_provisional_output() {
    async fn respond(axum::Json(_body): axum::Json<Value>) -> axum::response::Response {
        let completed = json!({
            "type":"response.completed",
            "response":{
                "output":[
                    {"type":"message","content":[{"type":"output_text","text":"I will read it. "}]},
                    {"type":"function_call","call_id":"read-1","name":"read_element","arguments":"{\"id\":\"p1\"}"}
                ],
                "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
            }
        });
        let sse = [
            format!(
                "data: {}\n\n",
                json!({"type":"response.output_text.delta","delta":"I will read it. "})
            ),
            format!("data: {completed}\n\n"),
            "data: [DONE]\n\n".into(),
        ]
        .concat();
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(sse))
            .unwrap()
    }
    let app = axum::Router::new().route("/v1/responses", axum::routing::post(respond));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new(
        format!("http://{address}"),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let specs = corpus_specs();
    let messages = vec![
        ToolMessage::User("What is in the document?".into()),
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "intent-1".into(),
            name: TASK_INTENT_TOOL.into(),
            arguments: json!({
                "kind":"answer",
                "use_attached_sources":false,"use_web_search":false,
                "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
            }),
            meta: Some(json!({"provider":"papyrus","local":true})),
        }]),
        ToolMessage::ToolResult {
            call_id: "intent-1".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> Fact"
            ),
        },
    ];
    let output = std::sync::Mutex::new(String::new());
    let sink = |text: &str| output.lock().unwrap().push_str(text);
    let step = client
        .chat_tools_stream(messages, &specs, ToolStreamSinks::output_only(&sink))
        .await
        .expect("mixed text and an authorized call");
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: mixed conversational text is discarded as a protocol
    // error or as provisional required-phase output.
    assert_eq!(&*output.lock().unwrap(), "I will read it. ");
    let ToolChatResponse::Calls(calls) = step.response else {
        panic!("mixed output must keep the authorized call");
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read_element");
    assert_eq!(
        calls[0]
            .meta
            .as_ref()
            .and_then(|meta| meta.get("assistant_text"))
            .and_then(Value::as_str),
        Some("I will read it. ")
    );
}

#[test]
fn ut_pap_221_openai_preserves_opaque_output_for_replay() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: Reasoning or unknown OpenAI output fields are lost,
    // exposed as text, reordered, or reconstructed instead of replayed.
    let output = json!([
        {"type":"reasoning","id":"r1","encrypted_content":"opaque","future":{"x":7}},
        {"type":"function_call","call_id":"c1","name":"file_read","arguments":"{\"source_id\":\"s\",\"path\":\"\",\"range_mode\":\"lines\",\"offset\":1,\"count\":20}"}
    ]);
    let parsed = parse_response(&json!({"output": output}), &[]).unwrap();
    let ToolChatResponse::Calls(calls) = parsed else {
        panic!("calls")
    };
    assert_eq!(calls[0].meta.as_ref().unwrap()["output"], output);
    assert_eq!(
        map_messages(vec![ToolMessage::AssistantToolCalls(calls)])[0],
        output[0]
    );
}

#[test]
fn ut_pap_354_preserves_every_completed_openai_replay_item() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: any old or recent opaque reasoning envelope changes,
    // or canonical calls, results, and an approved file are lost/reordered.
    let batch = |id: &str, opaque: &str| {
        let output = json!([
            {"type":"reasoning","id":format!("reason-{id}"),"encrypted_content":opaque},
            {"type":"function_call","call_id":id,"name":"read_element","arguments":format!("{{\"id\":\"{id}\"}}")}
        ]);
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: id.into(),
            name: "read_element".into(),
            arguments: json!({"id":id}),
            meta: Some(json!({"provider":"openai","output":output})),
        }])
    };
    let messages = vec![
        ToolMessage::User("inspect".into()),
        batch("old-1", "OLD-OPAQUE-ONE-WITH-PADDING"),
        ToolMessage::ToolResult {
            call_id: "old-1".into(),
            name: "read_element".into(),
            content: "first exact result".into(),
        },
        batch("old-2", "OLD-OPAQUE-TWO-WITH-PADDING"),
        ToolMessage::FileResult {
            call_id: "old-2".into(),
            name: "read_element".into(),
            content: "approved exact file result".into(),
            file: crate::llm::FileInput {
                name: "evidence.txt".into(),
                mime_type: "text/plain".into(),
                bytes: std::sync::Arc::new(b"exact bytes".to_vec()),
                page_range: None,
            },
        },
        batch("latest", "LATEST-OPAQUE-BYTE-EXACT"),
        ToolMessage::ToolResult {
            call_id: "latest".into(),
            name: "read_element".into(),
            content: "latest exact result".into(),
        },
    ];
    let full = map_messages(messages.clone());
    let compacted = faithful_stateless_replay(messages.clone());
    assert_eq!(compacted, messages);
    assert_eq!(map_messages(compacted), full);
}

async fn mock_openai(
    responses: Vec<Value>,
) -> (
    OpenAiResponsesClient,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    mock_openai_with_web_search(responses, false).await
}

async fn mock_openai_with_web_search(
    responses: Vec<Value>,
    web_search: bool,
) -> (
    OpenAiResponsesClient,
    std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
) {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct State {
        responses: Arc<Mutex<VecDeque<Value>>>,
        requests: Arc<Mutex<Vec<Value>>>,
    }
    async fn respond(
        axum::extract::State(state): axum::extract::State<State>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        state.requests.lock().unwrap().push(body);
        let value = state
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted OpenAI response");
        if state.requests.lock().unwrap().last().unwrap()["stream"] == true {
            let completed = json!({
                "type":"response.completed",
                "response":value
            });
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(format!(
                    "data: {completed}\n\ndata: [DONE]\n\n"
                )))
                .unwrap()
        } else {
            axum::response::Response::builder()
                .header("content-type", "application/json")
                .body(axum::body::Body::from(value.to_string()))
                .unwrap()
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = State {
        responses: Arc::new(Mutex::new(responses.into())),
        requests: requests.clone(),
    };
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (
        OpenAiResponsesClient::new(
            format!("http://{address}"),
            "gpt-test".into(),
            "secret".into(),
            web_search,
            "medium".into(),
        ),
        requests,
    )
}

fn output_message(text: &str) -> Value {
    json!({"output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
}

fn output_call(id: &str, name: &str, arguments: Value) -> Value {
    json!({"output":[{
        "type":"function_call",
        "call_id":id,
        "name":name,
        "arguments":serde_json::to_string(&arguments).unwrap()
    }]})
}

#[tokio::test]
async fn ut_pap_354_conversation_sends_only_unacknowledged_delta() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a resumed OpenAI step replays the provider-native
    // function call, omits its result, stores statelessly, or loses rules.
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct State {
        responses: Arc<Mutex<VecDeque<Value>>>,
        requests: Arc<Mutex<Vec<Value>>>,
    }
    async fn respond(
        axum::extract::State(state): axum::extract::State<State>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::Json<Value> {
        state.requests.lock().unwrap().push(body);
        axum::Json(state.responses.lock().unwrap().pop_front().unwrap())
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = State {
        responses: Arc::new(Mutex::new(VecDeque::from([
            output_call("call-1", "read", json!({})),
            output_message("done"),
        ]))),
        requests: requests.clone(),
    };
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-test".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "medium".into(),
        OpenAiTurnContext::default(),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_test".into(),
            },
        )),
        true,
    );
    let tools = vec![ToolSpec {
        name: "read".into(),
        description: "read".into(),
        parameters: json!({"type":"object","properties":{}}),
    }];
    let mut messages = vec![
        ToolMessage::System("rules".into()),
        ToolMessage::User("question".into()),
    ];
    let first = client
        .chat_tools_whole(messages.clone(), &tools)
        .await
        .unwrap();
    let ToolChatResponse::Calls(calls) = first.response else {
        panic!("call")
    };
    messages.push(ToolMessage::AssistantToolCalls(calls));
    messages.push(ToolMessage::ToolResult {
        call_id: "call-1".into(),
        name: "read".into(),
        content: "result".into(),
    });
    client.chat_tools_whole(messages, &tools).await.unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests[0]["conversation"], "conv_test");
    assert_eq!(
        requests[0]["context_management"],
        json!([{"type":"compaction","compact_threshold":100000}])
    );
    assert!(requests[0].get("store").is_none());
    assert_eq!(requests[0]["instructions"], "rules");
    assert_eq!(requests[1]["input"].as_array().unwrap().len(), 1);
    assert_eq!(requests[1]["input"][0]["type"], "function_call_output");
    assert_eq!(requests[1]["input"][0]["output"], "result");
}

#[tokio::test]
async fn ut_pap_354_stale_conversation_falls_back_once() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a pre-output 400, 403, or 404 from a previously accepted
    // Conversation terminates the turn instead of one full stateless retry.
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct State(Arc<Mutex<Vec<Value>>>, axum::http::StatusCode);
    async fn respond(
        axum::extract::State(state): axum::extract::State<State>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        let mut requests = state.0.lock().unwrap();
        requests.push(body);
        if requests.len() == 1 {
            axum::response::Response::builder()
                .status(state.1)
                .body(axum::body::Body::from(r#"{"error":{"message":"stale"}}"#))
                .unwrap()
        } else {
            axum::response::Response::builder()
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    output_message("recovered").to_string(),
                ))
                .unwrap()
        }
    }
    for status in [
        axum::http::StatusCode::BAD_REQUEST,
        axum::http::StatusCode::FORBIDDEN,
        axum::http::StatusCode::NOT_FOUND,
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = axum::Router::new()
            .route("/v1/responses", axum::routing::post(respond))
            .with_state(State(requests.clone(), status));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OpenAiResponsesClient::new_with_context(
            format!("http://{address}"),
            "gpt-test".into(),
            crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
            false,
            "medium".into(),
            OpenAiTurnContext::default(),
            None,
            Some(OpenAiConversationLease::new(
                super::super::OpenAiConversationState {
                    version: 1,
                    id: "conv_stale".into(),
                },
            )),
            false,
        );
        let step = client
            .chat_tools_whole(
                vec![
                    ToolMessage::System("rules".into()),
                    ToolMessage::User("continue".into()),
                ],
                &[],
            )
            .await
            .expect("stale Conversation retries statelessly");
        assert!(
            matches!(step.response, ToolChatResponse::Message(ref value) if value == "recovered")
        );
        assert_eq!(step.telemetry.len(), 2);
        assert_eq!(step.telemetry[0].outcome, "conversation_rejected");
        assert_eq!(step.telemetry[1].outcome, "completed");
        client
            .chat_tools_whole(vec![ToolMessage::User("follow up".into())], &[])
            .await
            .expect("invalidated client remains usable statelessly");
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0]["conversation"], "conv_stale");
        assert_eq!(requests[1]["store"], false);
        assert!(requests[1].get("conversation").is_none());
        assert_eq!(requests[2]["store"], false);
        assert!(requests[2].get("conversation").is_none());
    }
}

#[tokio::test]
async fn ut_pap_354_exhausted_conversation_falls_back_once() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: max_messages leaves the exhausted Conversation active, so Low, Medium, and High all fail again on the next request.
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct State(Arc<Mutex<Vec<Value>>>, Arc<Mutex<VecDeque<Value>>>);
    async fn respond(
        axum::extract::State(state): axum::extract::State<State>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::Json<Value> {
        state.0.lock().unwrap().push(body);
        axum::Json(state.1.lock().unwrap().pop_front().unwrap())
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(VecDeque::from([
        json!({"status":"incomplete","incomplete_details":{"reason":"max_messages"},"output":[{"type":"message","content":[{"type":"output_text","text":"partial"}]}]}),
        json!({"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}),
        output_message("followed up"),
    ])));
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(State(requests.clone(), responses));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-test".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "low".into(),
        OpenAiTurnContext::default(),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_exhausted".into(),
            },
        )),
        false,
    );
    let error = client
        .chat_tools_whole(
            vec![
                ToolMessage::System("rules".into()),
                ToolMessage::User("continue".into()),
            ],
            &[],
        )
        .await
        .expect_err("the one recovery attempt remains terminal when it also fails");
    assert!(error.to_string().contains("max_output_tokens"));
    let step = client
        .chat_tools_whole(vec![ToolMessage::User("follow up".into())], &[])
        .await
        .expect("the next user turn remains usable and stateless");
    assert!(
        matches!(step.response, ToolChatResponse::Message(ref value) if value == "followed up")
    );
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["conversation"], "conv_exhausted");
    assert_eq!(requests[1]["store"], false);
    assert!(requests[1].get("conversation").is_none());
    assert_eq!(requests[2]["store"], false);
    assert!(requests[2].get("conversation").is_none());
}

#[tokio::test]
async fn it_pap_157_streamed_max_messages_recovers_without_partial_output() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: streamed partial text is shown or its max_messages terminal cannot enter the same one-time recovery as JSON.
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let app = axum::Router::new().route("/v1/responses", axum::routing::post(move || {
        let current = seen.fetch_add(1, Ordering::SeqCst);
        async move {
            let sse = if current == 0 {
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\ndata: {\"type\":\"response.incomplete\",\"response\":{\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_messages\"}}}\n\ndata: [DONE]\n\n".to_string()
            } else {
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"recovered\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"recovered\"}]}]}}\n\ndata: [DONE]\n\n".to_string()
            };
            axum::response::Response::builder().header("content-type", "text/event-stream").body(axum::body::Body::from(sse)).unwrap()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-test".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "high".into(),
        OpenAiTurnContext::default(),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_stream_exhausted".into(),
            },
        )),
        false,
    );
    let displayed = Mutex::new(String::new());
    let sink = |text: &str| displayed.lock().unwrap().push_str(text);
    let step = client
        .chat_tools_stream(
            vec![ToolMessage::User("continue".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("streamed max_messages recovers");
    assert!(matches!(step.response, ToolChatResponse::Message(ref value) if value == "recovered"));
    assert_eq!(&*displayed.lock().unwrap(), "recovered");
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn ut_pap_354_context_length_exceeded_json_and_stream_recover_once() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: context_length_exceeded on an active OpenAI Conversation leaves the
    // poisoned handle active, strips context_management on provider-default, or retries
    // stateless / non-exhaustion failed responses.
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct State(Arc<Mutex<Vec<Value>>>, Arc<Mutex<VecDeque<Value>>>);
    async fn respond(
        axum::extract::State(state): axum::extract::State<State>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::Json<Value> {
        state.0.lock().unwrap().push(body);
        axum::Json(state.1.lock().unwrap().pop_front().unwrap())
    }

    // Case A: non-streaming failed context_length_exceeded on active Conversation at provider-default.
    let dir = tempfile::tempdir().unwrap();
    let conversation_path = dir.path().join("conv_overflow_json.json");
    let context_path = dir.path().join("ctx_overflow_json.json");
    crate::library_fs::write(&conversation_path, b"conv").unwrap();
    crate::library_fs::write(&context_path, b"ctx").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(VecDeque::from([
        json!({
            "status": "failed",
            "error": {
                "code": "context_length_exceeded",
                "message": "Your input exceeds the context window of this model."
            }
        }),
        output_message("recovered"),
        output_message("followed up"),
    ])));
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(State(requests.clone(), responses));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let lease = OpenAiConversationLease::new(super::super::OpenAiConversationState {
        version: 1,
        id: "conv_overflow_json".into(),
    });
    let guard = Arc::new(super::super::session::OpenAiConversationPersistenceGuard {
        lease: lease.clone(),
        conversation_path: conversation_path.clone(),
        context_path: context_path.clone(),
    });
    let mut client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-6.3-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "provider-default".into(),
        OpenAiTurnContext::default(),
        None,
        Some(lease.clone()),
        false,
    );
    client.persistence = Some(guard.clone());
    let step = client
        .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
        .await
        .expect("context_length_exceeded on active Conversation recovers once");
    assert!(matches!(step.response, ToolChatResponse::Message(ref value) if value == "recovered"));
    assert!(!lease.is_active(), "exhausted lease must be invalidated");
    let follow_up = client
        .chat_tools_whole(vec![ToolMessage::User("next".into())], &[])
        .await
        .expect("follow-up stays stateless after invalidation");
    assert!(
        matches!(follow_up.response, ToolChatResponse::Message(ref value) if value == "followed up")
    );
    drop(client);
    drop(guard);
    assert!(
        !conversation_path.exists() && !context_path.exists(),
        "invalidated persistence guard must delete both sidecars"
    );
    {
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 3);
        assert_eq!(captured[0]["conversation"], "conv_overflow_json");
        assert!(captured[0].get("reasoning").is_none());
        assert_eq!(
            captured[0]["context_management"],
            json!([{"type":"compaction","compact_threshold":100000}])
        );
        assert_eq!(captured[1]["store"], false);
        assert!(captured[1].get("conversation").is_none());
        assert!(captured[1].get("reasoning").is_none());
        assert_eq!(
            captured[1]["context_management"],
            json!([{"type":"compaction","compact_threshold":100000}])
        );
        assert_eq!(captured[2]["store"], false);
        assert!(captured[2].get("conversation").is_none());
    }

    // Case B: stateless context_length_exceeded never retries.
    let stateless_requests = Arc::new(Mutex::new(Vec::new()));
    let stateless_responses = Arc::new(Mutex::new(VecDeque::from([json!({
        "status": "failed",
        "error": {
            "code": "context_length_exceeded",
            "message": "Your input exceeds the context window of this model."
        }
    })])));
    let stateless_app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(State(stateless_requests.clone(), stateless_responses));
    let stateless_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stateless_address = stateless_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(stateless_listener, stateless_app)
            .await
            .unwrap()
    });
    let stateless_client = OpenAiResponsesClient::new_with_context(
        format!("http://{stateless_address}"),
        "gpt-6.3-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "provider-default".into(),
        OpenAiTurnContext::default(),
        None,
        None,
        false,
    );
    let stateless_err = stateless_client
        .chat_tools_whole(vec![ToolMessage::User("go".into())], &[])
        .await
        .expect_err("stateless context_length_exceeded remains terminal");
    assert!(stateless_err
        .to_string()
        .contains("context_length_exceeded"));
    assert_eq!(stateless_requests.lock().unwrap().len(), 1);

    // Case C: non-exhaustion response.failed codes never retry even on an active Conversation.
    for code in [
        "invalid_request_error",
        "server_error",
        "misalignment_policy_violation",
    ] {
        let non_exhausted_requests = Arc::new(Mutex::new(Vec::new()));
        let non_exhausted_responses = Arc::new(Mutex::new(VecDeque::from([json!({
            "status": "failed",
            "error": { "code": code, "message": "failed" }
        })])));
        let non_exhausted_app = axum::Router::new()
            .route("/v1/responses", axum::routing::post(respond))
            .with_state(State(
                non_exhausted_requests.clone(),
                non_exhausted_responses,
            ));
        let non_exhausted_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let non_exhausted_address = non_exhausted_listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(non_exhausted_listener, non_exhausted_app)
                .await
                .unwrap()
        });
        let active_lease = OpenAiConversationLease::new(super::super::OpenAiConversationState {
            version: 1,
            id: "conv_non_exhausted".into(),
        });
        let client = OpenAiResponsesClient::new_with_context(
            format!("http://{non_exhausted_address}"),
            "gpt-6.3-astra".into(),
            crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
            false,
            "provider-default".into(),
            OpenAiTurnContext::default(),
            None,
            Some(active_lease.clone()),
            false,
        );
        assert!(client
            .chat_tools_whole(vec![ToolMessage::User("go".into())], &[])
            .await
            .is_err());
        assert_eq!(non_exhausted_requests.lock().unwrap().len(), 1);
        assert!(active_lease.is_active());
    }

    // Case D: one retry failing with another terminal reason still leaves lease invalidated.
    let retry_fail_dir = tempfile::tempdir().unwrap();
    let retry_conv = retry_fail_dir.path().join("conv_retry_fail.json");
    let retry_ctx = retry_fail_dir.path().join("ctx_retry_fail.json");
    crate::library_fs::write(&retry_conv, b"conv").unwrap();
    crate::library_fs::write(&retry_ctx, b"ctx").unwrap();
    let retry_fail_requests = Arc::new(Mutex::new(Vec::new()));
    let retry_fail_responses = Arc::new(Mutex::new(VecDeque::from([
        json!({
            "status": "failed",
            "error": { "code": "context_length_exceeded", "message": "overflow" }
        }),
        json!({
            "status": "incomplete",
            "incomplete_details": { "reason": "max_output_tokens" },
            "output": []
        }),
        output_message("next turn"),
    ])));
    let retry_fail_app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(State(retry_fail_requests.clone(), retry_fail_responses));
    let retry_fail_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let retry_fail_address = retry_fail_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(retry_fail_listener, retry_fail_app)
            .await
            .unwrap()
    });
    let retry_lease = OpenAiConversationLease::new(super::super::OpenAiConversationState {
        version: 1,
        id: "conv_retry_fail".into(),
    });
    let retry_guard = Arc::new(super::super::session::OpenAiConversationPersistenceGuard {
        lease: retry_lease.clone(),
        conversation_path: retry_conv.clone(),
        context_path: retry_ctx.clone(),
    });
    let retry_client = OpenAiResponsesClient::new_with_context(
        format!("http://{retry_fail_address}"),
        "gpt-6.3-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "provider-default".into(),
        OpenAiTurnContext::default(),
        None,
        Some(retry_lease.clone()),
        false,
    );
    let err = retry_client
        .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
        .await
        .expect_err("retry failing with max_output_tokens must remain terminal");
    assert!(err.to_string().contains("max_output_tokens"));
    assert!(!retry_lease.is_active());
    let next = retry_client
        .chat_tools_whole(vec![ToolMessage::User("follow up".into())], &[])
        .await
        .expect("subsequent step stays stateless");
    assert!(matches!(next.response, ToolChatResponse::Message(ref value) if value == "next turn"));
    drop(retry_guard);
    assert!(!retry_conv.exists() && !retry_ctx.exists());
    let retry_captured = retry_fail_requests.lock().unwrap();
    assert_eq!(retry_captured.len(), 3);
    assert_eq!(retry_captured[0]["conversation"], "conv_retry_fail");
    assert_eq!(retry_captured[1]["store"], false);
    assert_eq!(retry_captured[2]["store"], false);
}

#[tokio::test]
async fn it_pap_157_streamed_context_length_exceeded_recovers_without_partial_output() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: streamed response.failed or error context_length_exceeded fails permanently
    // on an active Conversation, leaks buffered partial output, or strips compaction on provider-default.
    use std::sync::{Arc, Mutex};

    // Subcase 1: SSE response.failed with error.code = context_length_exceeded.
    let captured_failed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_failed = captured_failed.clone();
    let app_failed = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let seen = seen_failed.clone();
            async move {
                let mut requests = seen.lock().unwrap();
                let current = requests.len();
                requests.push(body);
                let sse = if current == 0 {
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\ndata: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"Your input exceeds the context window of this model.\"}}}\n\ndata: [DONE]\n\n".to_string()
                } else {
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"recovered\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"recovered\"}]}]}}\n\ndata: [DONE]\n\n".to_string()
                };
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app_failed).await.unwrap() });
    let lease = OpenAiConversationLease::new(super::super::OpenAiConversationState {
        version: 1,
        id: "conv_stream_overflow".into(),
    });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-6.3-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "provider-default".into(),
        OpenAiTurnContext::default(),
        None,
        Some(lease.clone()),
        false,
    );
    let displayed = Mutex::new(String::new());
    let sink = |text: &str| displayed.lock().unwrap().push_str(text);
    let step = client
        .chat_tools_stream(
            vec![ToolMessage::User("continue".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("streamed response.failed context_length_exceeded recovers");
    assert!(matches!(step.response, ToolChatResponse::Message(ref value) if value == "recovered"));
    assert_eq!(&*displayed.lock().unwrap(), "recovered");
    assert!(!lease.is_active());
    {
        let requests = captured_failed.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["conversation"], "conv_stream_overflow");
        assert!(requests[0].get("reasoning").is_none());
        assert_eq!(
            requests[0]["context_management"],
            json!([{"type":"compaction","compact_threshold":100000}])
        );
        assert_eq!(requests[1]["store"], false);
        assert!(requests[1].get("conversation").is_none());
        assert!(requests[1].get("reasoning").is_none());
        assert_eq!(
            requests[1]["context_management"],
            json!([{"type":"compaction","compact_threshold":100000}])
        );
    }

    // Subcase 2: SSE top-level error event with code = context_length_exceeded.
    let captured_err = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_err = captured_err.clone();
    let app_err = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let seen = seen_err.clone();
            async move {
                let mut requests = seen.lock().unwrap();
                let current = requests.len();
                requests.push(body);
                let sse = if current == 0 {
                    "data: {\"type\":\"error\",\"code\":\"context_length_exceeded\",\"message\":\"exceeded\"}\n\ndata: [DONE]\n\n".to_string()
                } else {
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"recovered-err\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"recovered-err\"}]}]}}\n\ndata: [DONE]\n\n".to_string()
                };
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }
        }),
    );
    let err_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let err_address = err_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(err_listener, app_err).await.unwrap() });
    let err_lease = OpenAiConversationLease::new(super::super::OpenAiConversationState {
        version: 1,
        id: "conv_stream_err_overflow".into(),
    });
    let err_client = OpenAiResponsesClient::new_with_context(
        format!("http://{err_address}"),
        "gpt-6.3-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "provider-default".into(),
        OpenAiTurnContext::default(),
        None,
        Some(err_lease.clone()),
        false,
    );
    let displayed_err = Mutex::new(String::new());
    let sink_err = |text: &str| displayed_err.lock().unwrap().push_str(text);
    let err_step = err_client
        .chat_tools_stream(
            vec![ToolMessage::User("continue".into())],
            &[],
            ToolStreamSinks::output_only(&sink_err),
        )
        .await
        .expect("streamed error context_length_exceeded recovers");
    assert!(
        matches!(err_step.response, ToolChatResponse::Message(ref value) if value == "recovered-err")
    );
    assert_eq!(&*displayed_err.lock().unwrap(), "recovered-err");
    assert!(!err_lease.is_active());
    assert_eq!(captured_err.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn ut_pap_354_resumed_conversation_sends_orientation_only_on_first_step() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a resumed Conversation appends the Current document context packet again
    // on tool-result steps (cursor > 0), bloating the server-side Conversation.
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct State {
        responses: Arc<Mutex<VecDeque<Value>>>,
        requests: Arc<Mutex<Vec<Value>>>,
    }
    async fn respond(
        axum::extract::State(state): axum::extract::State<State>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::Json<Value> {
        state.requests.lock().unwrap().push(body);
        axum::Json(state.responses.lock().unwrap().pop_front().unwrap())
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = State {
        responses: Arc::new(Mutex::new(VecDeque::from([
            output_call("call-1", "read", json!({})),
            output_message("done"),
        ]))),
        requests: requests.clone(),
    };
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(respond))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-6.3-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "provider-default".into(),
        OpenAiTurnContext::new_with_document(vec![], None, "{\"rev\":1}".into()),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_resumed_orient".into(),
            },
        )),
        false,
    );
    let tools = vec![ToolSpec {
        name: "read".into(),
        description: "read".into(),
        parameters: json!({"type":"object","properties":{}}),
    }];
    let mut messages = vec![
        ToolMessage::System("rules".into()),
        ToolMessage::User("question".into()),
    ];
    let first = client
        .chat_tools_whole(messages.clone(), &tools)
        .await
        .unwrap();
    let ToolChatResponse::Calls(calls) = first.response else {
        panic!("expected tool call")
    };
    messages.push(ToolMessage::AssistantToolCalls(calls));
    messages.push(ToolMessage::ToolResult {
        call_id: "call-1".into(),
        name: "read".into(),
        content: "result".into(),
    });
    client.chat_tools_whole(messages, &tools).await.unwrap();
    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let step1_input = captured[0]["input"].as_array().unwrap();
    assert_eq!(
        step1_input
            .iter()
            .filter(|item| item["content"]
                .as_str()
                .is_some_and(|text| text.contains("Current document context packet")))
            .count(),
        1,
        "step 1 (cursor == 0) must send orientation once: {}",
        captured[0]["input"]
    );
    let step2_input = captured[1]["input"].as_array().unwrap();
    assert_eq!(
        step2_input.len(),
        1,
        "step 2 must carry only tool output: {}",
        captured[1]["input"]
    );
    assert_eq!(step2_input[0]["type"], "function_call_output");
    assert_eq!(
        step2_input
            .iter()
            .filter(|item| item["content"]
                .as_str()
                .is_some_and(|text| text.contains("Current document context packet")))
            .count(),
        0,
        "step 2 (cursor > 0) must not repeat orientation: {}",
        captured[1]["input"]
    );
}

#[tokio::test]
async fn ut_pap_354_misalignment_review_never_retries() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a safety-review 403 is treated as stale conversation
    // state and Papyrus dispatches a second request that may duplicate work.
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let requests = Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move || {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                axum::response::Response::builder()
                    .status(axum::http::StatusCode::FORBIDDEN)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"error":{"code":"misalignment_policy_violation","message":"review"}}"#,
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-6-astra".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "low".into(),
        OpenAiTurnContext::default(),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_review".into(),
            },
        )),
        false,
    );
    let error = client
        .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("misalignment_policy_violation"));
    assert!(error.contains("did not retry"));
    assert!(error.contains("were not automatically undone"));
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let streamed = stream_error(&json!({
        "code":"misalignment_policy_violation",
        "message":"review"
    }))
    .to_string();
    assert!(streamed.contains("did not retry"));
    let attempt = OpenAiAttemptError {
        error: stream_error(&json!({"code":"misalignment_policy_violation"})),
        status: Some(reqwest::StatusCode::FORBIDDEN),
        conversation_exhausted: false,
    };
    assert!(!attempt.is_stale_conversation());
}

#[tokio::test]
async fn ut_pap_354_ambiguous_failures_never_retry() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: rate limiting, server failure, or a transport error
    // causes an automatic duplicate model mutation request.
    use std::sync::{Arc, Mutex};
    for status in [
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
    ] {
        let count = Arc::new(Mutex::new(0_u64));
        let observed = count.clone();
        let app = axum::Router::new().route(
            "/v1/responses",
            axum::routing::post(move || {
                let observed = observed.clone();
                async move {
                    *observed.lock().unwrap() += 1;
                    status
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OpenAiResponsesClient::new_with_context(
            format!("http://{address}"),
            "gpt-test".into(),
            crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
            false,
            "medium".into(),
            OpenAiTurnContext::default(),
            None,
            Some(OpenAiConversationLease::new(
                super::super::OpenAiConversationState {
                    version: 1,
                    id: "conv_live".into(),
                },
            )),
            false,
        );
        assert!(client
            .chat_tools_whole(vec![ToolMessage::User("mutate".into())], &[])
            .await
            .is_err());
        assert_eq!(*count.lock().unwrap(), 1);
    }

    let count = Arc::new(Mutex::new(0_u64));
    let observed = count.clone();
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move || {
            let observed = observed.clone();
            async move {
                *observed.lock().unwrap() += 1;
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(
                        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"started\"}\n\n",
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-test".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "medium".into(),
        OpenAiTurnContext::default(),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_live".into(),
            },
        )),
        false,
    );
    let displayed = Mutex::new(String::new());
    let sink = |text: &str| displayed.lock().unwrap().push_str(text);
    assert!(client
        .chat_tools_stream(
            vec![ToolMessage::User("mutate".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .is_err());
    assert_eq!(*count.lock().unwrap(), 1);
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: partial text from an unterminated Responses stream
    // is projected as though the provider completed the answer.
    assert!(displayed.lock().unwrap().is_empty());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let client = OpenAiResponsesClient::new_with_context(
        format!("http://{address}"),
        "gpt-test".into(),
        crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
        false,
        "medium".into(),
        OpenAiTurnContext::default(),
        None,
        Some(OpenAiConversationLease::new(
            super::super::OpenAiConversationState {
                version: 1,
                id: "conv_live".into(),
            },
        )),
        false,
    );
    assert!(client
        .chat_tools_whole(vec![ToolMessage::User("mutate".into())], &[])
        .await
        .is_err());
}

fn reliability_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "get_outline".into(),
            description: "Read the outline".into(),
            parameters: json!({"type":"object","properties":{}}),
        },
        ToolSpec {
            name: "replace_element".into(),
            description: "Replace one element".into(),
            parameters: json!({
                "type":"object",
                "properties":{
                    "id":{"type":"string"},
                    "html":{"type":"string"},
                    "mode":{"type":"string","enum":["careful","fast"]}
                },
                "required":["id","html"]
            }),
        },
        task_intent_tool_spec(),
    ]
}

fn corpus_specs() -> Vec<ToolSpec> {
    let mut specs = reliability_specs();
    for name in [
        "read_element",
        "file_read",
        "scroll_document",
        "inspect_viewport",
    ] {
        specs.push(ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters: json!({"type":"object","properties":{}}),
        });
    }
    specs
}

fn successful_call(
    messages: &mut Vec<ToolMessage>,
    id: &str,
    name: &str,
    arguments: Value,
    content: &str,
) -> crate::llm::reliability_eval::RecordedToolCall {
    messages.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: arguments.clone(),
        meta: None,
    }]));
    messages.push(ToolMessage::ToolResult {
        call_id: id.into(),
        name: name.into(),
        content: content.into(),
    });
    crate::llm::reliability_eval::RecordedToolCall {
        name: name.into(),
        arguments,
        succeeded: true,
    }
}

fn exercise_openai_corpus_case(
    case: &crate::llm::reliability_eval::ReliabilityCase,
    provider: &str,
) -> crate::llm::reliability_eval::ReliabilityResult {
    let specs = corpus_specs();
    let mut messages = vec![ToolMessage::User(case.instruction.clone())];
    let opening = phase_request(&messages, &specs, false).unwrap();
    assert_model_led(&opening);
    for name in specs.iter().map(|tool| tool.name.as_str()) {
        assert!(
            opening.tools.iter().any(|tool| tool.name == name),
            "opening request hid {name}"
        );
    }
    let mut calls = vec![successful_call(
        &mut messages,
        "intent",
        TASK_INTENT_TOOL,
        json!({
            "kind": if case.expects_document_delta { "mutation" } else { "answer" },
            "use_attached_sources": case.needs_source,
            "use_web_search": false,
            "needs_layout_verification": case.needs_layout_verification,
            "use_parallel_helpers": false,
            "relevant_tools": []
        }),
        &format!("ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> Prior"),
    )];
    if let ToolMessage::AssistantToolCalls(batch) = &mut messages[1] {
        batch[0].meta = Some(json!({"provider":"papyrus","local":true}));
    }
    let mut verification = Vec::new();
    if case.needs_source {
        let source_phase = phase_request(&messages, &specs, false).unwrap();
        assert!(source_phase
            .tools
            .iter()
            .any(|tool| tool.name == "file_read"));
        calls.push(successful_call(
            &mut messages,
            "source",
            "file_read",
            json!({}),
            "source facts",
        ));
        verification.push("source_read".into());
    }
    if case.expects_document_delta {
        let mutation_phase = phase_request(&messages, &specs, false).unwrap();
        assert!(mutation_phase
            .tools
            .iter()
            .any(|tool| tool.name == "replace_element"));
        if case.id == "failure-recovery-en" {
            messages.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "failed-write".into(),
                name: "replace_element".into(),
                arguments: json!({}),
                meta: None,
            }]));
            messages.push(ToolMessage::ToolResult {
                call_id: "failed-write".into(),
                name: "replace_element".into(),
                content: "error: stale".into(),
            });
            calls.push(crate::llm::reliability_eval::RecordedToolCall {
                name: "replace_element".into(),
                arguments: json!({}),
                succeeded: false,
            });
            assert!(phase_request(&messages, &specs, false)
                .unwrap()
                .tools
                .iter()
                .any(|tool| tool.name == "replace_element"));
        }
        calls.push(successful_call(
            &mut messages,
            "write",
            "replace_element",
            json!({"id":"p1","html":"<p>result</p>"}),
            "ok: applied",
        ));
    } else if !case.needs_source {
        let evidence_phase = phase_request(&messages, &specs, false).unwrap();
        assert!(
            evidence_phase
                .tools
                .iter()
                .any(|tool| tool.name == "read_element"),
            "evidence remains callable: {:?}",
            evidence_phase
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
        );
        calls.push(successful_call(
            &mut messages,
            "evidence",
            "read_element",
            json!({"id":"p1"}),
            "<p>fact</p>",
        ));
    }
    if case.needs_layout_verification {
        let layout_phase = phase_request(&messages, &specs, false).unwrap();
        assert!(layout_phase
            .tools
            .iter()
            .any(|tool| tool.name == "inspect_viewport"));
        calls.push(successful_call(
            &mut messages,
            "inspect",
            "inspect_viewport",
            json!({}),
            "clear",
        ));
        verification.push("inspect_viewport_after_write".into());
    }
    let complete = phase_request(&messages, &specs, false).unwrap();
    if case.needs_source {
        assert!(complete.tools.iter().any(|tool| tool.name == "file_read"));
    }
    if case.expects_document_delta {
        assert!(complete
            .tools
            .iter()
            .any(|tool| tool.name == "replace_element"));
    }
    assert!(
        !complete.tools.is_empty() || specs.iter().all(|tool| tool.name == TASK_INTENT_TOOL),
        "authorized tools remain at completion"
    );
    assert!(complete.tool_choice.is_none());
    let request_count = messages
        .iter()
        .filter(|message| {
            matches!(
                message,
                ToolMessage::AssistantToolCalls(calls)
                    if !calls.iter().all(|call| call.meta.as_ref().is_some_and(|meta| {
                        meta["provider"] == "papyrus" && meta["local"] == true
                    }))
            )
        })
        .count() as u64
        + 1;
    let ceiling = if case.id != "failure-recovery-en"
        && matches!(case.operation.as_str(), "answer" | "mutation")
    {
        2
    } else {
        3
    };
    assert!(
        request_count <= ceiling,
        "{} used {request_count} OpenAI execution requests; ceiling is {ceiling}",
        case.id
    );
    crate::llm::reliability_eval::ReliabilityResult {
        case_id: case.id.clone(),
        seed: case.seed,
        provider: provider.into(),
        success: true,
        first_action: TASK_INTENT_TOOL.into(),
        tool_calls: calls,
        document_delta: case.expects_document_delta,
        verification,
        truthful_reply: true,
        request_count,
        input_tokens: None,
        output_tokens: None,
        latency_ms: None,
        watchdog_stopped: false,
    }
}

#[tokio::test]
async fn it_pap_157_enforces_intent_phases_across_http() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: opening intent hides the catalogue, or ordinary prose
    // is rejected as “OpenAI returned prose while a tool phase was required”.
    let specs = reliability_specs();
    let (client, requests) = mock_openai(vec![output_message("I changed it.")]).await;
    let step = client
        .chat_tools_whole(vec![ToolMessage::User("change it".into())], &specs)
        .await
        .expect("ordinary opening prose is accepted");
    assert!(
        matches!(step.response, ToolChatResponse::Message(ref text) if text == "I changed it.")
    );
    let opening = requests.lock().unwrap()[0].clone();
    assert!(opening.get("tool_choice").is_none());
    assert!(opening["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == TASK_INTENT_TOOL));
    assert!(opening["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "replace_element"));

    let empty_answer = vec![
            ToolMessage::User("What is this company?".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "empty-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                arguments: json!({"kind":"answer","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "empty-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                content: format!(
                    "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n{EMPTY_DOCUMENT_OUTLINE}"
                ),
            },
        ];
    let (client, requests) =
        mock_openai_with_web_search(vec![output_message("The company answer.")], true).await;
    let step = client
        .chat_tools_whole(empty_answer, &specs)
        .await
        .expect("an empty-document answer enters completion");
    assert!(
        matches!(step.response, ToolChatResponse::Message(ref text) if text == "The company answer.")
    );
    {
        let captured = requests.lock().unwrap();
        assert_eq!(captured.len(), 1, "completion needs one Responses request");
        assert!(captured[0].get("tool_choice").is_none());
        assert!(
            captured[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "replace_element"),
            "completion keeps authorized tools: {}",
            captured[0]["tools"]
        );
    }

    let mut source_mutation_specs = specs.clone();
    source_mutation_specs.push(ToolSpec {
        name: "replace_document".into(),
        description: "Replace the empty document".into(),
        parameters: json!({
            "type":"object",
            "properties":{"html":{"type":"string"}},
            "required":["html"]
        }),
    });
    let source_empty_mutation = vec![
            ToolMessage::User("Research DScore and create the document".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "empty-source-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                arguments: json!({"kind":"mutation","use_attached_sources":false,"use_web_search":true,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "empty-source-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                content: format!(
                    "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n{EMPTY_DOCUMENT_OUTLINE}"
                ),
            },
        ];
    let researched_write_response = json!({
        "output":[
            {"type":"web_search_call", "id":"search-1", "status":"completed"},
            {"type":"function_call", "call_id":"write-1", "name":"replace_document", "arguments":"{\"html\":\"<h1>DScore</h1>\"}"}
        ]
    });
    let (client, requests) =
        mock_openai_with_web_search(vec![researched_write_response], true).await;
    let step = client
        .chat_tools_whole(source_empty_mutation.clone(), &source_mutation_specs)
        .await
        .expect("OpenAI native research and the Papyrus write share one response");
    assert!(
        matches!(step.response, ToolChatResponse::Calls(ref calls) if calls[0].name == "replace_document")
    );
    let request = requests.lock().unwrap()[0].clone();
    assert!(request.get("tool_choice").is_none());
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["type"] == "web_search"));
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "replace_document"));

    let (client, _) = mock_openai_with_web_search(
        vec![output_call(
            "unsourced-write",
            "replace_document",
            json!({"html":"<h1>Guess</h1>"}),
        )],
        true,
    )
    .await;
    let unsourced = client
        .chat_tools_whole(source_empty_mutation, &source_mutation_specs)
        .await
        .expect("ordinary conversation does not require a web-search phase");
    assert!(
        matches!(unsourced.response, ToolChatResponse::Calls(ref calls) if calls[0].name == "replace_document")
    );

    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: a source-grounded answer cannot request native web
    // search, or prose is accepted without a completed hosted-search item.
    let web_answer_messages = vec![
            ToolMessage::User("What is today's UTC date?".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "web-answer-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                arguments: json!({
                    "kind":"answer",
                    "use_attached_sources":false,
                    "use_web_search":true,
                    "needs_layout_verification":false,
                    "use_parallel_helpers":false,
                    "relevant_tools":[]
                }),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "web-answer-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                content: format!(
                    "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n{EMPTY_DOCUMENT_OUTLINE}"
                ),
            },
        ];
    let grounded_answer = json!({
        "output":[
            {"type":"web_search_call","id":"search-answer","status":"completed"},
            {"type":"message","content":[{"type":"output_text","text":"Grounded date"}]}
        ]
    });
    let (client, requests) = mock_openai_with_web_search(vec![grounded_answer], true).await;
    let answer = client
        .chat_tools_whole(web_answer_messages, &specs)
        .await
        .expect("completed hosted search grounds an answer");
    assert!(
        matches!(answer.response, ToolChatResponse::Message(ref text) if text == "Grounded date")
    );
    let request = requests.lock().unwrap()[0].clone();
    assert!(request.get("tool_choice").is_none());
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["type"] == "web_search"));
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "replace_element"));

    let missing_outline = vec![
        ToolMessage::User("change it".into()),
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "i0".into(),
            name: TASK_INTENT_TOOL.into(),
            arguments: json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}),
            meta: None,
        }]),
        ToolMessage::ToolResult {
            call_id: "i0".into(),
            name: TASK_INTENT_TOOL.into(),
            content: "ok: task intent accepted".into(),
        },
    ];
    let (client, requests) = mock_openai(vec![output_call("bad", "get_outline", json!({}))]).await;
    client
        .chat_tools_whole(missing_outline, &specs)
        .await
        .expect("an authorized get_outline remains callable without a required intent phase");
    let request = requests.lock().unwrap()[0].clone();
    assert!(request.get("tool_choice").is_none());
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "get_outline"));

    let mut after_intent = vec![
        ToolMessage::User("change it".into()),
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: "i1".into(),
            name: TASK_INTENT_TOOL.into(),
            arguments: json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}),
            meta: None,
        }]),
        ToolMessage::ToolResult {
            call_id: "i1".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"
            ),
        },
    ];
    let (client, requests) = mock_openai(vec![output_message("done")]).await;
    let step = client
        .chat_tools_whole(after_intent.clone(), &specs)
        .await
        .expect("prose after intent is ordinary conversation");
    assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "done"));
    let request = requests.lock().unwrap()[0].clone();
    assert!(request.get("tool_choice").is_none());
    assert!(request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "replace_element"));
    let replace = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "replace_element")
        .expect("replace_element stays advertised");
    assert_eq!(
        replace["parameters"]["properties"]["mode"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        replace["parameters"]["properties"]["mode"]["enum"],
        json!(["careful", "fast", null])
    );

    after_intent.push(ToolMessage::AssistantToolCalls(vec![ToolCall {
        id: "e1".into(),
        name: "replace_element".into(),
        arguments: json!({"id":"p1","html":"<h1>new</h1>"}),
        meta: None,
    }]));
    after_intent.push(ToolMessage::ToolResult {
        call_id: "e1".into(),
        name: "replace_element".into(),
        content: "error: stale".into(),
    });
    let (client, requests) = mock_openai(vec![output_call(
        "e2",
        "replace_element",
        json!({"id":"p1","html":"<h1>new</h1>"}),
    )])
    .await;
    client
        .chat_tools_whole(after_intent, &specs)
        .await
        .expect("failed write retains mutation phase");
    let retained = requests.lock().unwrap()[0].clone();
    assert!(retained.get("tool_choice").is_none());
    assert!(retained["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "replace_element"));

    let phase_specs = corpus_specs();
    let mut source_layout = vec![ToolMessage::User("use the brief and redesign".into())];
    successful_call(
        &mut source_layout,
        "si",
        TASK_INTENT_TOOL,
        json!({"kind":"mutation","use_attached_sources":true,"use_web_search":false,"needs_layout_verification":true,"use_parallel_helpers":false,"relevant_tools":[]}),
        &format!("ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"),
    );
    let (client, requests) =
        mock_openai(vec![output_call("wrong", "replace_element", json!({}))]).await;
    client
        .chat_tools_whole(source_layout.clone(), &phase_specs)
        .await
        .expect("authorized writes stay callable while source evidence is still required");
    let source_request = requests.lock().unwrap()[0].clone();
    assert!(source_request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "file_read"));
    assert!(source_request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "replace_element"));

    successful_call(
        &mut source_layout,
        "sr",
        "file_read",
        json!({}),
        "brief facts",
    );
    successful_call(
        &mut source_layout,
        "sw",
        "replace_element",
        json!({"id":"p1","html":"<h1>new</h1>"}),
        "ok: applied",
    );
    let (client, requests) = mock_openai(vec![output_message("done")]).await;
    let step = client
        .chat_tools_whole(source_layout, &phase_specs)
        .await
        .expect("ordinary prose after a write is not a required layout phase");
    assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "done"));
    let layout_request = requests.lock().unwrap()[0].clone();
    assert!(layout_request.get("tool_choice").is_none());
    let layout_names: Vec<&str> = layout_request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(layout_names.contains(&"inspect_viewport"));
    assert!(layout_names.contains(&"replace_element"));
}

#[tokio::test]
async fn it_pap_157_sends_faithful_completed_replay() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: the HTTP request drops or reconstructs any completed
    // native output envelope instead of replaying exact calls/results.
    let specs = reliability_specs();
    let native_call = |id: &str, name: &str, arguments: Value, opaque: &str| {
        let output = json!([
            {"type":"reasoning","id":format!("r-{id}"),"encrypted_content":opaque},
            {"type":"function_call","call_id":id,"name":name,"arguments":arguments.to_string()}
        ]);
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
            meta: Some(json!({"provider":"openai","output":output})),
        }])
    };
    let intent = json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]});
    let write = json!({"id":"p1","html":"<p>new</p>"});
    let messages = vec![
        ToolMessage::User("change it".into()),
        native_call(
            "intent",
            TASK_INTENT_TOOL,
            intent,
            "OLD-INTENT-OPAQUE-WITH-PADDING",
        ),
        ToolMessage::ToolResult {
            call_id: "intent".into(),
            name: TASK_INTENT_TOOL.into(),
            content: format!(
                "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"
            ),
        },
        native_call(
            "failed",
            "replace_element",
            write.clone(),
            "OLD-FAILED-OPAQUE-WITH-PADDING",
        ),
        ToolMessage::ToolResult {
            call_id: "failed".into(),
            name: "replace_element".into(),
            content: "error: stale".into(),
        },
        native_call(
            "latest",
            "replace_element",
            write,
            "LATEST-OPAQUE-BYTE-EXACT",
        ),
        ToolMessage::ToolResult {
            call_id: "latest".into(),
            name: "replace_element".into(),
            content: "ok: applied".into(),
        },
    ];
    let (client, requests) = mock_openai(vec![output_message("done")]).await;
    let (uncompacted_input, uploads, _) = client
        .prepare_turn_messages(messages.clone())
        .await
        .expect("uncompacted reference input");
    assert!(uploads.is_empty());
    client
        .chat_tools_whole(messages, &specs)
        .await
        .expect("completed phase accepts prose");
    let request = requests.lock().unwrap()[0].clone();
    let serialized = serde_json::to_string(&request["input"]).unwrap();
    assert!(serialized.contains("OLD-INTENT-OPAQUE"));
    assert!(serialized.contains("OLD-FAILED-OPAQUE"));
    assert!(serialized.contains("LATEST-OPAQUE-BYTE-EXACT"));
    for exact in ["intent", "failed", "latest", "error: stale", "ok: applied"] {
        assert!(
            serialized.contains(exact),
            "missing exact replay item {exact}"
        );
    }
    assert_eq!(request["input"], Value::Array(uncompacted_input));
}

#[tokio::test]
async fn ut_pap_354_emits_explicit_parallel_policy_and_result_contracts() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: an OpenAI request omits its parallel policy or a
    // function leaves success fields and the error convention implicit.
    let tool = ToolSpec {
        name: "plugin_probe".into(),
        description: "Probe the plugin.".into(),
        parameters: json!({"type":"object","properties":{},"required":[],"additionalProperties":false}),
    };
    let (client, requests) = mock_openai(vec![output_message("done")]).await;
    client
        .chat_tools_whole(vec![ToolMessage::User("probe".into())], &[tool])
        .await
        .expect("unmanaged response");
    let request = &requests.lock().unwrap()[0];
    assert_eq!(request["parallel_tool_calls"], false);
    let description = request["tools"][0]["description"].as_str().unwrap();
    assert!(description.contains("Result contract:"));
    assert!(description.contains("Failure contract:"));
    assert!(description.contains("UTF-8"));
    assert!(description.contains("error:"));

    let mut all_application_tools = crate::authoring::tool_specs();
    all_application_tools.extend(crate::authoring::helper_tool_specs());
    let definitions = client
        .tool_definitions(Some(&all_application_tools), false)
        .unwrap();
    for definition in definitions {
        let description = definition["description"].as_str().unwrap();
        assert!(description.contains("Result contract:"));
        assert!(description.contains("Failure contract:"));
    }

    let phase_specs = corpus_specs();
    let mut evidence_messages = vec![ToolMessage::User("read it".into())];
    successful_call(
        &mut evidence_messages,
        "intent-read",
        TASK_INTENT_TOOL,
        json!({
            "kind":"answer","use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        &format!("ok: accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> fact"),
    );
    let evidence = phase_request(&evidence_messages, &phase_specs, false).unwrap();
    assert_eq!(evidence.name, "evidence");
    assert!(
        !evidence.parallel_tool_calls,
        "a mixed read/write catalogue must not enable parallel calls"
    );

    let mut mutation_messages = vec![ToolMessage::User("change it".into())];
    successful_call(
        &mut mutation_messages,
        "intent-write",
        TASK_INTENT_TOOL,
        json!({
            "kind":"mutation","use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        &format!("ok: accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"),
    );
    let mutation = phase_request(&mutation_messages, &phase_specs, false).unwrap();
    assert_eq!(mutation.name, "mutation");
    assert!(!mutation.parallel_tool_calls);
}

#[test]
fn ut_pap_354_rejects_non_completed_response_statuses() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: failed or incomplete provider output is parsed as a
    // completed answer, or its bounded provider reason is discarded.
    for response in [
        json!({"status":"failed","error":{"code":"server_error","message":"provider failed"},"output":[]}),
        json!({"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}),
    ] {
        let error = parse_response(&response, &[]).expect_err("terminal status must fail");
        let text = error.to_string();
        assert!(text.contains("provider failed") || text.contains("max_output_tokens"));
    }
}

#[tokio::test]
async fn it_pap_157_rejects_stream_terminal_failures_without_partial_output() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: a failed, incomplete, or error SSE terminal loses
    // its reason or projects buffered partial answer text as completed.
    for (terminal, expected) in [
        (
            json!({"type":"response.failed","response":{"status":"failed","error":{"code":"server_error","message":"provider failed"}}}),
            "provider failed",
        ),
        (
            json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}}),
            "max_output_tokens",
        ),
        (
            json!({"type":"error","code":"rate_limit_exceeded","message":"slow down"}),
            "slow down",
        ),
    ] {
        let terminal = terminal.to_string();
        let app = axum::Router::new().route(
                "/v1/responses",
                axum::routing::post(move || {
                    let terminal = terminal.clone();
                    async move {
                        let sse = format!(
                            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}}\n\ndata: {terminal}\n\ndata: [DONE]\n\n"
                        );
                        axum::response::Response::builder()
                            .header("content-type", "text/event-stream")
                            .body(axum::body::Body::from(sse))
                            .unwrap()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OpenAiResponsesClient::new(
            format!("http://{address}"),
            "gpt-test".into(),
            "secret".into(),
            false,
            "medium".into(),
        );
        let displayed = Mutex::new(String::new());
        let sink = |text: &str| displayed.lock().unwrap().push_str(text);
        let error = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("terminal event must fail");
        assert!(error.to_string().contains(expected));
        assert!(displayed.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn ut_pap_354_failed_and_incomplete_streams_keep_stated_usage() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: response.failed or response.incomplete drops usage
    // because later extraction looks only at response.completed.
    for (terminal, expected, input, output, total) in [
        (
            json!({"type":"response.failed","response":{"status":"failed","error":{"code":"server_error","message":"provider failed"},"usage":{"input_tokens":11,"output_tokens":2,"total_tokens":13}}}),
            "provider failed",
            11u64,
            2u64,
            13u64,
        ),
        (
            json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":7,"output_tokens":4,"total_tokens":11}}}),
            "max_output_tokens",
            7,
            4,
            11,
        ),
    ] {
        let terminal = terminal.to_string();
        let app = axum::Router::new().route(
            "/v1/responses",
            axum::routing::post(move || {
                let terminal = terminal.clone();
                async move {
                    let sse = format!(
                        "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}}\n\ndata: {terminal}\n\ndata: [DONE]\n\n"
                    );
                    axum::response::Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from(sse))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OpenAiResponsesClient::new(
            format!("http://{address}"),
            "gpt-test".into(),
            "secret".into(),
            false,
            "medium".into(),
        );
        let displayed = Mutex::new(String::new());
        let sink = |text: &str| displayed.lock().unwrap().push_str(text);
        let error = client
            .chat_tools_stream(
                vec![ToolMessage::User("go".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("terminal event must fail");
        let crate::llm::LlmError::Accounted(message, usage) = error.inner().clone() else {
            panic!("failed/incomplete usage must travel as Accounted, got {error}");
        };
        assert!(
            message.contains(expected),
            "inner provider reason is preserved: {message}"
        );
        let usage = usage.expect("stated usage on the failed/incomplete response object");
        assert_eq!(usage.input, Some(input));
        assert_eq!(usage.output, Some(output));
        assert_eq!(usage.total, Some(total));
        assert!(displayed.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn ut_pap_354_openai_http_error_after_dispatch_is_accounted() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: OpenAI 500 after send succeeded is Unavailable and
    // disappears from main-turn accounting.
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(|| async {
            axum::response::Response::builder()
                .status(500)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    r#"{"error":{"message":"server overloaded","code":"server_error"}}"#,
                ))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new(
        format!("http://{address}"),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let error = client
        .chat_tools_stream(
            vec![ToolMessage::User("go".into())],
            &[],
            ToolStreamSinks::output_only(&|_| {}),
        )
        .await
        .expect_err("dispatched HTTP error must fail");
    let crate::llm::LlmError::Accounted(message, usage) = error.inner().clone() else {
        panic!("dispatched HTTP error must be Accounted, got {error}");
    };
    assert!(
        message.contains("500") || message.contains("overloaded"),
        "provider status is preserved: {message}"
    );
    assert!(usage.is_none(), "unknown consumption stays unknown");
}

#[tokio::test]
async fn ut_pap_354_openai_connect_failure_is_not_dispatched() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: a local connect refusal is stored as an unknown AI call.
    let client = OpenAiResponsesClient::new(
        "http://127.0.0.1:1".into(),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let error = client
        .chat_tools_whole(vec![ToolMessage::User("go".into())], &[])
        .await
        .expect_err("closed port is not a provider request");
    assert!(
        matches!(error.inner(), crate::llm::LlmError::Unavailable(_)),
        "pre-dispatch connect must stay Unavailable, got {error}"
    );
}

#[tokio::test]
async fn ut_pap_354_openai_header_timeout_is_accounted_unknown() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: a header timeout after accept is omitted from the turn.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            std::mem::forget(stream);
        }
    });
    let client = OpenAiResponsesClient::new_with_timeout(
        format!("http://{address}"),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
        std::time::Duration::from_millis(200),
    );
    let error = client
        .chat_tools_stream(
            vec![ToolMessage::User("go".into())],
            &[],
            ToolStreamSinks::output_only(&|_| {}),
        )
        .await
        .expect_err("header timeout must fail");
    let crate::llm::LlmError::Accounted(message, usage) = error.inner().clone() else {
        panic!("header timeout after dispatch must be Accounted, got {error}");
    };
    assert!(
        message.contains("cannot reach OpenAI"),
        "send/header timeout keeps the transport message: {message}"
    );
    assert!(usage.is_none(), "header timeout consumption is unknown");
}

#[tokio::test]
async fn ut_pap_354_openai_invalid_json_after_dispatch_is_accounted() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: a 200 body that is not JSON stays unaccounted Protocol.
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(|| async {
            axum::response::Response::builder()
                .status(200)
                .header("content-type", "application/json")
                .body(axum::body::Body::from("not-json{"))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = OpenAiResponsesClient::new(
        format!("http://{address}"),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let error = client
        .chat_tools_whole(vec![ToolMessage::User("go".into())], &[])
        .await
        .expect_err("invalid JSON after dispatch must fail");
    let crate::llm::LlmError::Accounted(message, usage) = error.inner().clone() else {
        panic!("dispatched invalid JSON must be Accounted, got {error}");
    };
    assert!(
        message.contains("invalid OpenAI response JSON"),
        "decode wording is preserved: {message}"
    );
    assert!(usage.is_none(), "unreadable JSON consumption is unknown");
}

#[tokio::test]
async fn it_pap_157_reports_exact_openai_request_telemetry() {
    // CONFORMANCE: REQ-PAP-247 / IT-PAP-157
    // COUNTEREXAMPLE: OpenAI request telemetry omits its phase, guesses
    // serialized bytes, loses provider usage, or reports no elapsed time.
    let (client, requests) = mock_openai(vec![json!({
            "status":"completed",
            "output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}],
            "usage":{"input_tokens":11,"output_tokens":2,"total_tokens":13,"input_tokens_details":{"cached_tokens":7}}
        })])
        .await;
    let step = client
        .chat_tools_whole(vec![ToolMessage::User("hello".into())], &[])
        .await
        .expect("measured OpenAI response");
    let telemetry = step.telemetry.first().expect("OpenAI request telemetry");
    let request = requests.lock().unwrap()[0].clone();
    assert_eq!(telemetry.phase, "unmanaged");
    assert_eq!(
        telemetry.request_bytes,
        serde_json::to_vec(&request).unwrap().len() as u64
    );
    assert_eq!(step.usage.as_ref().unwrap().input, Some(11));
    assert_eq!(step.usage.as_ref().unwrap().output, Some(2));
    assert_eq!(step.usage.as_ref().unwrap().total, Some(13));
    assert_eq!(step.usage.as_ref().unwrap().cached, Some(7));
}

async fn assembled_openai_mutation() -> crate::authoring::ToolLoopResult {
    let specs = reliability_specs();
    let (client, requests) = mock_openai(vec![
        with_openai_usage(
            output_call(
                "edit-1",
                "replace_element",
                json!({"id":"p1","html":"<h1>Requested result</h1>"}),
            ),
            11,
            5,
            16,
        ),
        with_openai_usage(
            output_message("The requested result is now in the document."),
            13,
            7,
            20,
        ),
    ])
    .await;
    let first = ToolChatStep::local(ToolChatResponse::Calls(vec![ToolCall {
        id: "intent-1".into(),
        name: TASK_INTENT_TOOL.into(),
        arguments: json!({"kind":"mutation","use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]}),
        meta: Some(json!({"provider":"papyrus","local":true})),
    }]));
    let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let result = crate::authoring::run_tool_loop(
        &client,
        vec![ToolMessage::User("Create the requested result".into())],
        &specs,
        "<h1>Prior text</h1>".into(),
        first,
        &events,
        crate::config::ToolLoopConfig {
            max_iterations: 10,
            max_identical_calls: 3,
            max_stale_reads: 6,
            max_no_progress_writes: 3,
            max_request_chars: 0,
        },
        false,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("assembled OpenAI authoring loop");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "replace_element"),
        "first execution keeps mutation tools"
    );
    assert!(requests[1].get("tool_choice").is_none());
    assert!(
        requests[1]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "replace_element"),
        "completion keeps mutation tools callable"
    );
    result
}

#[tokio::test]
async fn st_pap_187_assembled_openai_corpus_enforces_completion() {
    // CONFORMANCE: REQ-PAP-247 / ST-PAP-187
    // COUNTEREXAMPLE: the assembled adapter and authoring loop complete
    // after outline inspection while leaving the document unchanged, or
    // skip selected helpers or either independently selected source.
    let result = assembled_openai_mutation().await;
    assert!(result.body.contains(">Requested result</h1>"));
    assert!(result.write_attempted);
    assert!(result.reply.contains("requested result"));
    // CONFORMANCE: REQ-PAP-247 / ST-PAP-187
    // CONFORMANCE: REQ-PAP-308 / ST-PAP-187
    // COUNTEREXAMPLE: local intent is counted as an unmeasured provider call
    // and hides This answer / Document so far.
    assert_eq!(
        result.usage.counted_calls(),
        2,
        "router is outside this loop; two execution requests"
    );
    assert_eq!(result.usage.measured_calls(), 2);
    assert_eq!(result.usage.tokens(), Some(36));
    assert_eq!(result.usage_calls.len(), 2);
    assert!(result.failed.is_none());

    let mut combined_specs = reliability_specs();
    combined_specs.push(ToolSpec {
        name: "replace_document".into(),
        description: "Replace the empty document".into(),
        parameters: json!({
            "type":"object",
            "properties":{"html":{"type":"string"}},
            "required":["html"]
        }),
    });
    for name in ["plan_work", "assign_helpers", "list_helper_jobs"] {
        combined_specs.push(ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters: json!({"type":"object","properties":{}}),
        });
    }
    let mut combined = vec![
            ToolMessage::User("Use the folder and current web, with helpers".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "combined-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                arguments: json!({
                    "kind":"mutation",
                    "use_attached_sources":true,
                    "use_web_search":true,
                    "needs_layout_verification":false,
                    "use_parallel_helpers":true,
                    "relevant_tools":[]
                }),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "combined-intent".into(),
                name: TASK_INTENT_TOOL.into(),
                content: format!(
                    "ok: task intent accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\n{EMPTY_DOCUMENT_OUTLINE}"
                ),
            },
        ];
    assert_eq!(
        phase_request(&combined, &combined_specs, true)
            .unwrap()
            .name,
        "helpers"
    );
    successful_call(
        &mut combined,
        "combined-helpers",
        "assign_helpers",
        json!({}),
        "ok: helpers assigned",
    );
    assert_eq!(
        phase_request(&combined, &combined_specs, true)
            .unwrap()
            .name,
        "attached_source"
    );
    successful_call(
        &mut combined,
        "combined-attached",
        "file_read",
        json!({"source_id":"folder","path":"README.md"}),
        "attached evidence",
    );
    let web_phase = phase_request(&combined, &combined_specs, true).unwrap();
    assert_eq!(web_phase.name, "web_mutation");
    assert!(web_phase.include_web_search);
    assert!(web_phase
        .tools
        .iter()
        .any(|tool| tool.name == "replace_document"));
    let researched_write = ToolCall {
        id: "combined-write".into(),
        name: "replace_document".into(),
        arguments: json!({"html":"<h1>Combined evidence</h1>"}),
        meta: Some(json!({
            "provider":"openai",
            "output":[{"type":"web_search_call","status":"completed"}]
        })),
    };
    combined.push(ToolMessage::AssistantToolCalls(vec![researched_write]));
    combined.push(ToolMessage::ToolResult {
        call_id: "combined-write".into(),
        name: "replace_document".into(),
        content: "ok: document replaced".into(),
    });
    assert_eq!(
        phase_request(&combined, &combined_specs, true)
            .unwrap()
            .name,
        "complete"
    );

    let corpus = crate::llm::reliability_eval::corpus().unwrap();
    for case in &corpus.cases {
        let row = exercise_openai_corpus_case(case, "openai-auto");
        assert_eq!(row.first_action, TASK_INTENT_TOOL);
        assert_eq!(
            row.tool_calls
                .iter()
                .filter(|call| call.name == TASK_INTENT_TOOL)
                .count(),
            1,
            "{} must combine intent and orientation once",
            case.id
        );
        if case.id == "mutation-en" {
            assert_eq!(row.request_count, 2);
            assert!(row
                .tool_calls
                .iter()
                .all(|call| call.name != "get_outline" && call.name != "read_element"));
        }
        if case.operation == "answer" {
            assert!(row.request_count <= 2);
            assert!(row
                .tool_calls
                .iter()
                .any(|call| call.name == "read_element" && call.succeeded));
            assert!(!row.document_delta);
        }
        let ceiling = if case.id != "failure-recovery-en"
            && matches!(case.operation.as_str(), "answer" | "mutation")
        {
            2
        } else {
            3
        };
        assert!(
            row.request_count <= ceiling,
            "{} exceeded its optimized execution-request ceiling",
            case.id
        );
        if case.needs_source {
            assert!(row
                .tool_calls
                .iter()
                .any(|call| call.name == "file_read" && call.succeeded));
        }
        if case.needs_layout_verification {
            let write = row
                .tool_calls
                .iter()
                .position(|call| call.name == "replace_element" && call.succeeded)
                .unwrap();
            let inspect = row
                .tool_calls
                .iter()
                .position(|call| call.name == "inspect_viewport" && call.succeeded)
                .unwrap();
            assert!(inspect > write);
        }
    }
    for complexity in ["routine", "standard", "complex", "exceptional"] {
        let mutation = json!({"use_attached_sources":false,"use_web_search":false,"needs_layout_verification":false,"use_parallel_helpers":false});
        let sourced = json!({"use_attached_sources":true,"use_web_search":true,"needs_layout_verification":false,"use_parallel_helpers":false});
        let layout = json!({"use_attached_sources":false,"use_web_search":false,"needs_layout_verification":true,"use_parallel_helpers":false});
        assert!(matches!(
            super::super::policy(complexity, "mutation", &mutation),
            ("gpt-5.6-terra", "medium") | ("gpt-5.6-sol", "high")
        ));
        assert!(matches!(
            super::super::policy(complexity, "answer", &sourced),
            ("gpt-5.6-terra", "medium") | ("gpt-5.6-sol", "high")
        ));
        assert_eq!(
            super::super::policy(complexity, "mutation", &layout),
            ("gpt-5.6-sol", "high")
        );
    }
}

#[tokio::test]
async fn at_pap_125_automated_same_seed_provider_reliability() {
    // CONFORMANCE: REQ-PAP-247 / AT-PAP-125
    // COUNTEREXAMPLE: the author sees a confident completion message but
    // the requested result is absent from the final document.
    let result = assembled_openai_mutation().await;
    assert!(result.body.contains("Requested result"));
    assert!(!result.body.contains("Prior text"));
    assert!(!result.body.is_empty());
    assert!(result.write_attempted);

    let corpus = crate::llm::reliability_eval::corpus().unwrap();
    let mut rows = Vec::new();
    for case in &corpus.cases {
        for provider in ["openai-auto", "openai-luna", "openai-terra", "openai-sol"] {
            rows.push(exercise_openai_corpus_case(case, provider));
        }
    }
    for provider in ["openai-auto", "openai-luna", "openai-terra", "openai-sol"] {
        let provider_rows = rows
            .iter()
            .filter(|row| row.provider == provider)
            .cloned()
            .collect::<Vec<_>>();
        crate::llm::reliability_eval::validate_provider_results(&corpus, provider, &provider_rows)
            .unwrap();
    }
}

#[test]
fn ut_pap_334_research_helper_retains_native_web_search() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: unmanaged helper tools silently remove the selected provider's native search.
    let specs = crate::authoring::helper_tool_specs();
    assert!(phase_request(&[], &specs, true).unwrap().include_web_search);
    assert!(
        !phase_request(&[], &specs, false)
            .unwrap()
            .include_web_search
    );
    let compose = crate::authoring::compose_tool_specs(false);
    assert!(
        !phase_request(&[], &compose, true)
            .unwrap()
            .include_web_search
    );
}

fn openai_function_response(name: &str, arguments: &Value) -> Value {
    json!({
        "output": [{
            "type": "function_call",
            "call_id": "c1",
            "name": name,
            "arguments": arguments.to_string()
        }]
    })
}

fn parsed_arguments(name: &str, arguments: &Value, tools: &[ToolSpec]) -> Value {
    let ToolChatResponse::Calls(calls) =
        parse_response(&openai_function_response(name, arguments), tools).unwrap()
    else {
        panic!("expected function calls");
    };
    calls[0].arguments.clone()
}

#[test]
fn ut_pap_549_openai_optional_nulls_restore_local_semantics() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-549
    // COUNTEREXAMPLE: {id:"p1",source_id:null} fails local validation, a nested
    // optional null survives into dispatch, a meaningful native null is dropped,
    // or another provider silently accepts the null.
    let tools = crate::authoring::tool_specs();
    let read_element = tools
        .iter()
        .find(|spec| spec.name == "read_element")
        .cloned()
        .expect("read_element");
    let outline = tools
        .iter()
        .find(|spec| spec.name == "get_outline")
        .cloned()
        .expect("get_outline");
    let search = tools
        .iter()
        .find(|spec| spec.name == "search_files")
        .cloned()
        .expect("search_files");
    let insert = tools
        .iter()
        .find(|spec| spec.name == "insert_image")
        .cloned()
        .expect("insert_image");

    let unrestored = json!({"id":"p1","source_id":null});
    assert_eq!(
        crate::llm::validate_tool_arguments(&read_element, &unrestored).unwrap_err(),
        "$input.source_id: value has the wrong type",
        "the generic validator must keep refusing unrestored OpenAI nulls"
    );

    let restored = parsed_arguments("read_element", &unrestored, &tools);
    assert_eq!(restored, json!({"id":"p1"}));
    assert!(crate::llm::validate_tool_arguments(&read_element, &restored).is_ok());

    assert_eq!(
        parsed_arguments("get_outline", &json!({"source_id":null}), &tools),
        json!({})
    );
    assert!(crate::llm::validate_tool_arguments(&outline, &json!({})).is_ok());

    let restored_search = parsed_arguments(
        "search_files",
        &json!({"source_id":null,"query":"budget"}),
        &tools,
    );
    assert_eq!(restored_search, json!({"query":"budget"}));
    assert!(crate::llm::validate_tool_arguments(&search, &restored_search).is_ok());

    let restored_insert = parsed_arguments(
        "insert_image",
        &json!({
            "source_id":"img-1",
            "path":"",
            "alt":"photo",
            "id":null,
            "position":null
        }),
        &tools,
    );
    assert_eq!(
        restored_insert,
        json!({"source_id":"img-1","path":"","alt":"photo"})
    );
    assert!(crate::llm::validate_tool_arguments(&insert, &restored_insert).is_ok());

    let nested = ToolSpec {
        name: "nested_fixture".into(),
        description: String::new(),
        parameters: json!({
            "type": "object",
            "properties": {
                "options": {
                    "type": "object",
                    "properties": {
                        "mode": {"type":"string","enum":["fast","careful"]}
                    }
                },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": {"type":"string"}
                        }
                    }
                },
                "native_null": {"type":["string","null"]}
            },
            "required": ["native_null"]
        }),
    };
    let nested_tools = vec![nested.clone()];
    let restored_nested = parsed_arguments(
        "nested_fixture",
        &json!({
            "options": {"mode": null},
            "items": [{"label": null}],
            "native_null": null
        }),
        &nested_tools,
    );
    assert_eq!(
        restored_nested,
        json!({"options":{},"items":[{}],"native_null":null})
    );
    assert!(crate::llm::validate_tool_arguments(&nested, &restored_nested).is_ok());

    let required_null = ToolSpec {
        name: "required_fixture".into(),
        description: String::new(),
        parameters: json!({
            "type": "object",
            "properties": {"id": {"type":"string"}},
            "required": ["id"]
        }),
    };
    let required_restored = parsed_arguments(
        "required_fixture",
        &json!({"id":null}),
        std::slice::from_ref(&required_null),
    );
    assert_eq!(required_restored, json!({"id":null}));
    assert!(crate::llm::validate_tool_arguments(&required_null, &required_restored).is_err());

    let closed = ToolSpec {
        name: "closed_fixture".into(),
        description: String::new(),
        parameters: json!({
            "type": "object",
            "properties": {"id": {"type":"string"}},
            "additionalProperties": false
        }),
    };
    let unknown = parsed_arguments(
        "closed_fixture",
        &json!({"id":"p1","extra":null}),
        std::slice::from_ref(&closed),
    );
    assert_eq!(unknown, json!({"id":"p1","extra":null}));
    assert!(crate::llm::validate_tool_arguments(&closed, &unknown).is_err());
}

#[test]
fn it_pap_216_openai_read_element_null_source_id_dispatches_current_document() {
    // CONFORMANCE: REQ-PAP-193 / IT-PAP-216
    // COUNTEREXAMPLE: the null source_id is refused as the wrong type, dispatch
    // never runs, or an unauthorized id is accepted after restoration.
    let tools = crate::authoring::tool_specs();
    let spec = tools
        .iter()
        .find(|spec| spec.name == "read_element")
        .cloned()
        .expect("read_element");
    let annotated = crate::tools::annotate("<p>Current paragraph</p>");
    let id = crate::tools::outline(&annotated)[0].id.clone();
    let restored = parsed_arguments(
        "read_element",
        &json!({"id": id, "source_id": null}),
        &tools,
    );
    assert!(
        crate::llm::validate_tool_arguments(&spec, &restored).is_ok(),
        "restored optional null must pass local validation"
    );
    let outcome = crate::authoring::dispatch(
        &ToolCall {
            id: "c1".into(),
            name: "read_element".into(),
            arguments: restored,
            meta: None,
        },
        &annotated,
        true,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    );
    assert!(
        outcome.result_text.contains("Current paragraph"),
        "restored current-document read must return the open document: {}",
        outcome.result_text
    );

    let unauthorized = parsed_arguments(
        "read_element",
        &json!({"id": id, "source_id": "not-attached"}),
        &tools,
    );
    assert_eq!(
        unauthorized.get("source_id").and_then(Value::as_str),
        Some("not-attached")
    );
    assert!(crate::llm::validate_tool_arguments(&spec, &unauthorized).is_ok());

    let outline = tools
        .iter()
        .find(|spec| spec.name == "get_outline")
        .expect("get_outline");
    let restored_outline = parsed_arguments("get_outline", &json!({"source_id": null}), &tools);
    assert_eq!(restored_outline, json!({}));
    assert!(crate::llm::validate_tool_arguments(outline, &restored_outline).is_ok());
    let outline_outcome = crate::authoring::dispatch(
        &ToolCall {
            id: "c2".into(),
            name: "get_outline".into(),
            arguments: restored_outline,
            meta: None,
        },
        &annotated,
        true,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    );
    assert!(
        outline_outcome.result_text.contains(&id),
        "restored outline must list the current document: {}",
        outline_outcome.result_text
    );

    let search = tools
        .iter()
        .find(|spec| spec.name == "search_files")
        .expect("search_files");
    let restored_search = parsed_arguments(
        "search_files",
        &json!({"source_id": null, "query": "Current"}),
        &tools,
    );
    assert_eq!(restored_search, json!({"query":"Current"}));
    assert!(crate::llm::validate_tool_arguments(search, &restored_search).is_ok());
}

#[test]
fn it_pap_217_constrained_source_id_survives_openai_strict_and_dispatch() {
    // CONFORMANCE: REQ-PAP-306 / IT-PAP-217
    // COUNTEREXAMPLE: provider conversion drops the enum, a file id remains
    // outline-valid, all-source search becomes required, or dispatch never
    // reads the intended document.
    use crate::authoring::model_tools::configure_source_tool_specs;
    use crate::local_sources::{ChatSource, ChatSources};

    fn source(id: &str, kind: &str) -> ChatSource {
        ChatSource {
            id: id.into(),
            name: id.into(),
            path: format!("/{id}"),
            in_context: true,
            kind: kind.into(),
            mime_type: None,
            size: None,
            digest: None,
            origin: None,
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        }
    }

    let mut tools = crate::authoring::tool_specs();
    let sources = ChatSources {
        generation: 11,
        sources: vec![
            source("doc-1", "document"),
            source("file-1", "file"),
            source("folder-1", "folder"),
        ],
    };
    configure_source_tool_specs(&mut tools, &sources, true);
    let outline = tools
        .iter()
        .find(|spec| spec.name == "get_outline")
        .cloned()
        .expect("get_outline");
    let read = tools
        .iter()
        .find(|spec| spec.name == "file_read")
        .cloned()
        .expect("file_read");
    let search = tools
        .iter()
        .find(|spec| spec.name == "search_files")
        .cloned()
        .expect("search_files");

    let outline_strict =
        strict_parameters("get_outline", &outline.parameters).expect("outline schema");
    assert_eq!(
        outline_strict["properties"]["source_id"]["enum"],
        json!(["doc-1", null])
    );
    let read_strict = strict_parameters("file_read", &read.parameters).expect("file_read schema");
    let read_ids = read_strict["properties"]["source_id"]["enum"]
        .as_array()
        .expect("readable enum");
    assert!(read_ids.contains(&json!("doc-1")));
    assert!(read_ids.contains(&json!("file-1")));
    assert!(read_ids.contains(&json!("folder-1")));
    let search_strict =
        strict_parameters("search_files", &search.parameters).expect("search schema");
    let search_required = search_strict["required"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        search_required.iter().any(|value| value == "source_id"),
        "OpenAI strict lists every property as required"
    );
    let search_enum = search_strict["properties"]["source_id"]["enum"]
        .as_array()
        .expect("search enum");
    assert!(
        search_enum.contains(&Value::Null),
        "optional source_id remains nullable after strict conversion"
    );
    assert!(search_enum.contains(&json!("doc-1")));
    assert!(search_enum.contains(&json!("file-1")));

    let png = crate::config::FileUploadCapability {
        mime_types: vec!["image/png".into()],
    };
    let mut assembled = crate::authoring::tool_specs();
    assembled.extend(crate::authoring::inspection_tool_specs());
    assembled.push(crate::authoring::upload_tool_spec(&png.mime_types, false));
    assembled.push(crate::authoring::view_image_tool_spec(false));
    configure_source_tool_specs(
        &mut assembled,
        &ChatSources {
            generation: 12,
            sources: vec![source("img-1", "image")],
        },
        true,
    );
    let client = OpenAiResponsesClient::new(
        "https://api.openai.invalid".into(),
        "gpt-test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let body = client
        .request_body(Vec::new(), Some(&assembled), false)
        .expect("attached managed image must not fail OpenAI strict conversion");
    let tools = body["tools"].as_array().expect("tools");
    let view = tools
        .iter()
        .find(|tool| tool["name"] == "view_image")
        .expect("view_image remains advertised");
    assert!(
        view["parameters"]["properties"].get("handle").is_some(),
        "view_image stays handle-based: {}",
        view["parameters"]
    );
    assert!(
        view["parameters"]["properties"].get("source_id").is_none(),
        "view_image must not fabricate source_id: {}",
        view["parameters"]
    );
    let upload = tools
        .iter()
        .find(|tool| tool["name"] == "upload_file")
        .expect("upload_file");
    assert_eq!(
        upload["parameters"]["properties"]["source_id"]["type"],
        json!("string")
    );
    let upload_enum = upload["parameters"]["properties"]["source_id"]["enum"]
        .as_array()
        .expect("upload_file enum");
    assert!(upload_enum.contains(&json!("img-1")));

    assert!(crate::llm::validate_tool_arguments(&outline, &json!({"source_id": "doc-1"})).is_ok());
    assert!(
        crate::llm::validate_tool_arguments(&outline, &json!({"source_id": "file-1"})).is_err(),
        "a file id must not validate as an outline target"
    );
    assert!(crate::llm::validate_tool_arguments(&outline, &json!({})).is_ok());

    let annotated = crate::tools::annotate("<p>Current paragraph</p>");
    let id = crate::tools::outline(&annotated)[0].id.clone();
    let outcome = crate::authoring::dispatch(
        &ToolCall {
            id: "c1".into(),
            name: "get_outline".into(),
            arguments: json!({}),
            meta: None,
        },
        &annotated,
        true,
        &[],
        &[],
        &crate::plugins::authoring::PluginAuthoringSnapshot::default(),
    );
    assert!(
        outcome.result_text.contains(&id),
        "omitted source_id still outlines the current document: {}",
        outcome.result_text
    );
}

#[test]
fn ut_pap_354_follow_up_answer_accepts_prose_on_nonempty_document() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: a non-empty document forces tool_choice=required for
    // kind=answer, and Papyrus reports “OpenAI returned prose while a tool
    // phase was required”.
    let specs = corpus_specs();
    let mut messages = vec![ToolMessage::User("edit the document".into())];
    successful_call(
        &mut messages,
        "intent-edit",
        TASK_INTENT_TOOL,
        json!({
            "kind":"mutation","use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        &format!("ok: accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> old"),
    );
    successful_call(
        &mut messages,
        "write-1",
        "replace_element",
        json!({"id":"p1","html":"<p>edited</p>"}),
        "ok: applied",
    );
    messages.push(ToolMessage::User("Welche Stile gibt es noch?".into()));
    successful_call(
        &mut messages,
        "intent-answer",
        TASK_INTENT_TOOL,
        json!({
            "kind":"answer","use_attached_sources":false,"use_web_search":false,
            "needs_layout_verification":false,"use_parallel_helpers":false,"relevant_tools":[]
        }),
        &format!("ok: accepted\n\n{AUTHORITATIVE_OUTLINE_MARKER}\np1 <p> edited"),
    );
    let phase = phase_request(&messages, &specs, false).unwrap();
    assert_model_led(&phase);
    assert!(phase.tools.iter().any(|tool| tool.name == "read_element"));
    assert!(phase
        .tools
        .iter()
        .any(|tool| tool.name == "replace_element"));
    let prose = ToolChatResponse::Message("Manuscript, Plain, and Alpine Voltage remain.".into());
    assert!(
        validate_required_tool_response(
            &prose,
            &json!({"output":[]}),
            phase.tool_choice.as_ref(),
            phase.name
        )
        .is_ok(),
        "follow-up prose must not be rejected as a required tool phase"
    );
}

#[test]
fn ut_pap_354_mixed_text_and_tool_calls_are_accepted() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: mixed assistant text plus an authorized call is a
    // protocol error, or accompanying text is discarded as invalid prose.
    let specs = corpus_specs();
    let mixed = json!({
        "status":"completed",
        "output":[
            {"type":"message","content":[{"type":"output_text","text":"I will inspect the heading."}]},
            {"type":"function_call","call_id":"c1","name":"read_element","arguments":"{\"id\":\"p1\"}"}
        ]
    });
    let parsed = parse_response(&mixed, &specs).expect("mixed text and calls are valid");
    let ToolChatResponse::Calls(calls) = parsed else {
        panic!("mixed output must keep the authorized call");
    };
    assert_eq!(calls[0].name, "read_element");
    let text = calls[0]
        .meta
        .as_ref()
        .and_then(|meta| meta.get("assistant_text"))
        .and_then(Value::as_str);
    assert_eq!(text, Some("I will inspect the heading."));
    assert!(validate_required_tool_response(
        &ToolChatResponse::Calls(calls),
        &mixed,
        None,
        "complete"
    )
    .is_ok());
}

#[test]
fn ut_pap_575_content_schema_survives_strict_projection() {
    // CONFORMANCE: REQ-PAP-315 / UT-PAP-575
    // COUNTEREXAMPLE: strict projection drops dynamic map keys or a closed
    // operation field, preventing edits of a style created in the same turn.
    let spec = crate::style_workspace::content_tools::edit_spec();
    let strict = strict_parameters(&spec.name, &spec.parameters).unwrap();
    fn assert_projection(original: &Value, strict: &Value, path: &str) {
        if let Some(properties) = original.get("properties").and_then(Value::as_object) {
            assert_eq!(
                strict["additionalProperties"], false,
                "{path}: closed object"
            );
            let strict_properties = strict["properties"].as_object().unwrap();
            assert_eq!(
                properties.keys().collect::<Vec<_>>(),
                strict_properties.keys().collect::<Vec<_>>(),
                "{path}: every field retained"
            );
            let required: std::collections::BTreeSet<_> = strict["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert_eq!(
                required,
                properties.keys().map(String::as_str).collect(),
                "{path}: complete strict requirements"
            );
            for (name, property) in properties {
                assert_projection(
                    property,
                    &strict_properties[name],
                    &format!("{path}.{name}"),
                );
            }
        }
        if let Some(items) = original.get("items") {
            assert_projection(items, &strict["items"], &format!("{path}[]"));
        }
        if let Some(choices) = original.get("anyOf").and_then(Value::as_array) {
            assert_eq!(
                choices.len(),
                strict["anyOf"].as_array().unwrap().len(),
                "{path}: every branch"
            );
            for (i, choice) in choices.iter().enumerate() {
                assert_projection(choice, &strict["anyOf"][i], &format!("{path}|{i}"));
            }
        }
        if let Some(choices) = original.get("enum").and_then(Value::as_array) {
            for choice in choices {
                assert!(
                    strict["enum"].as_array().unwrap().contains(choice),
                    "{path}: enum {choice}"
                );
            }
        }
    }
    assert_projection(&spec.parameters, &strict, "edit_content");
    for operation in [
        json!({"op":"createStyle","label":"Copy","copyFromStyleId":"fresh-style-47","description":null,"localKey":null}),
        json!({"op":"updateElement","elementId":"fresh-element-91","target":{"styleIds":["fresh-style-47"]},"patchesByStyle":[{"styleId":"fresh-style-47","patch":[{"field":"css","old":"red","new":"blue"}]}]}),
    ] {
        let arguments = json!({"expectedRevision":47,"operations":[operation]});
        let projected = ToolSpec {
            parameters: strict.clone(),
            ..spec.clone()
        };
        crate::llm::validate_tool_arguments(&projected, &arguments).unwrap();
        let reply = json!({"status":"completed","output":[{"type":"function_call","name":"edit_content","call_id":"call-style","arguments":arguments.to_string()}]});
        let ToolChatResponse::Calls(calls) =
            parse_response(&reply, std::slice::from_ref(&spec)).unwrap()
        else {
            panic!("tool call lost")
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call-style");
        assert_eq!(calls[0].name, "edit_content");
        let edit = crate::style_workspace::content_tools::decode_edit(&calls[0].arguments).unwrap();
        assert_eq!(edit.expected_revision, 47);
        assert_eq!(edit.operations.len(), 1);
        let decoded = serde_json::to_value(&edit.operations[0]).unwrap();
        if operation["op"] == "createStyle" {
            assert_eq!(decoded["copyFromStyleId"], "fresh-style-47");
            assert_eq!(decoded["label"], "Copy");
            assert!(decoded["description"].is_null());
            assert!(decoded["localKey"].is_null());
        } else {
            assert_eq!(decoded["elementId"], "fresh-element-91");
            assert_eq!(decoded["target"]["styleIds"], json!(["fresh-style-47"]));
            assert_eq!(
                decoded["patchesByStyle"]["fresh-style-47"][0]["field"],
                "css"
            );
            assert_eq!(decoded["patchesByStyle"]["fresh-style-47"][0]["old"], "red");
            assert_eq!(
                decoded["patchesByStyle"]["fresh-style-47"][0]["new"],
                "blue"
            );
        }
    }
}

#[test]
fn ut_pap_245_openai_accepts_all_mcp_schema_envelopes() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: one complex write schema poisons the complete OpenAI
    // catalogue, removing usable read tools or changing their route identity.
    let client = OpenAiResponsesClient::new(
        "https://api.openai.invalid".into(),
        "test".into(),
        "secret".into(),
        false,
        "medium".into(),
    );
    let specs = crate::plugins::authoring::mcp_schema_test_cases()
        .iter()
        .enumerate()
        .map(|(i, schema)| {
            crate::plugins::authoring::mcp_tool_spec(
                &format!("mcp__fixture__tool_{i}"),
                "Server tool",
                schema,
            )
        })
        .collect::<Vec<_>>();
    let body = client
        .request_body(Vec::new(), Some(&specs), false)
        .unwrap();
    assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
    for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
        assert_eq!(wire["name"], spec.name);
        assert_eq!(wire["strict"], true);
        assert_eq!(wire["parameters"], spec.parameters);
        assert!(wire["description"]
            .as_str()
            .unwrap()
            .starts_with(&spec.description));
    }
}

#[test]
fn ut_pap_245_openai_mcp_streaming_catalogue_and_call_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: a large streaming catalogue loses a tool or the
    // Responses function-call parser corrupts the encoded JSON string.
    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    let client = OpenAiResponsesClient::new(
        "https://unused.invalid".into(),
        "configured-model".into(),
        "never-sent".into(),
        false,
        "medium".into(),
    );
    for count in [7, 128] {
        let specs = mcp_test_catalogue(count);
        for streaming in [false, true] {
            let body = client
                .request_body(Vec::new(), Some(&specs), streaming)
                .unwrap();
            assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
            for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
                assert_eq!(wire["name"], spec.name);
                assert_eq!(wire["parameters"], spec.parameters);
                assert!(wire["description"]
                    .as_str()
                    .unwrap()
                    .starts_with(&spec.description));
            }
        }
        assert_mcp_test_call(parse_response(&json!({"status":"completed","output":[{"type":"function_call","call_id":"call_mcp","name":"mcp__fixture__tool_0","arguments":mcp_test_envelope().to_string()}]}),&specs).unwrap());
    }
}

#[tokio::test]
async fn ut_pap_062_openai_submits_files_above_old_limits() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: OpenAI receives neither a >48 MiB document nor a >20 MiB image.
    use crate::llm::attachment_tests::{assert_inline, endpoint, file};
    for (mime, size) in [
        ("image/png", 20 * 1024 * 1024 + 1),
        ("application/pdf", 48 * 1024 * 1024 + 1),
    ] {
        let endpoint=endpoint(json!({"id":"r","output":[{"type":"message","content":[{"type":"output_text","text":"accepted"}]}]})).await;
        let client = OpenAiResponsesClient::new(
            endpoint.url.clone(),
            "model".into(),
            "synthetic".into(),
            false,
            "medium".into(),
        );
        client
            .chat_tools_whole(vec![file(mime, size)], &[])
            .await
            .unwrap();
        if mime == "image/png" {
            assert_inline(&endpoint, size, mime);
        } else {
            let requests = endpoint.requests.lock().unwrap();
            assert_eq!(requests[0].0, "/v1/files");
            assert!(requests[0].1.windows(5).any(|w| w == b"%PDF-"));
            assert_eq!(
                requests[0].1.iter().filter(|b| **b == b'x').count(),
                size - 5
            );
        }
    }
}

#[test]
fn ut_pap_354_document_append_is_a_phase_managed_write() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: document append bypasses write-phase authority or is described as a plugin result.
    assert!(is_write_tool("append_document"));
    assert!(is_phase_managed_tool("append_document"));
    let spec = crate::authoring::tool_specs()
        .into_iter()
        .find(|s| s.name == "append_document")
        .unwrap();
    let description = openai_tool_description(&spec);
    assert!(description.contains("acknowledgement describing the applied document mutation"));
    assert!(description.contains("error:"));
    assert!(!description.contains("plugin-defined"));
}

#[tokio::test]
async fn ut_pap_968_openai_marks_temporary_failures() {
    // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
    // COUNTEREXAMPLE: a busy OpenAI answer is not marked temporary, or
    // a refused request (400, 401) is.
    for (status, temporary) in crate::llm::UT_PAP_968_STATUSES {
        let base = crate::llm::status_endpoint(status).await;
        let client = OpenAiResponsesClient::new_with_context(
            base,
            "gpt-test".into(),
            crate::llm::openai::OpenAiAuth::ApiKey("secret".into()),
            false,
            "medium".into(),
            OpenAiTurnContext::default(),
            None,
            None,
            false,
        );
        let error = client
            .chat_tools_whole(vec![ToolMessage::User("hello".into())], &[])
            .await
            .expect_err("scripted failure");
        assert_eq!(error.is_transient(), temporary, "{status}: {error}");
    }
}

#[test]
fn ut_pap_968_openai_incomplete_is_retryable_while_policy_stop_is_not() {
    // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
    // COUNTEREXAMPLE: OpenAI response.incomplete (e.g. max_output_tokens)
    // leaves is_transient() false and strands the user without Try again, or
    // marks content_filter / misalignment_policy_violation as retryable.
    let incomplete_tokens = response_terminal_error(&json!({
        "status": "incomplete",
        "incomplete_details": { "reason": "max_output_tokens" }
    }));
    assert!(incomplete_tokens.is_transient(), "{incomplete_tokens}");

    let content_filter = response_terminal_error(&json!({
        "status": "incomplete",
        "incomplete_details": { "reason": "content_filter" }
    }));
    assert!(!content_filter.is_transient(), "{content_filter}");

    let safety = response_terminal_error(&json!({
        "status": "incomplete",
        "error": { "code": "misalignment_policy_violation", "message": "safety stop" }
    }));
    assert!(!safety.is_transient(), "{safety}");
}
