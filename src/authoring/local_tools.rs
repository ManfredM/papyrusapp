//! REQ-PAP-344 / DET-PAP-339: lossless definitions stay outside local prompts.
use crate::llm::{ToolCall, ToolMessage, ToolSpec};
use serde_json::json;

pub(crate) const SEARCH: &str = "find_tools";
/// REQ-PAP-414 / DET-PAP-339 (issue #1687): only tools of connected
/// integrations are deferred. Loading a tool changes the tool list at the
/// start of a local prompt and makes the engine read the whole conversation
/// again; Papyrus's own tools are few enough to offer from the start.
const INTEGRATION_PREFIX: &str = "mcp__";
const LIMIT: usize = 4;

pub(crate) fn is_local(name: &str) -> bool {
    name.starts_with("llamacpp/") || name.starts_with("mistralrs/") || name.starts_with("prism/")
}

const LOCAL_GUIDANCE: &str = "You are Papyrus, an assistant for inspecting, discussing and creating documents. Infer the user intent from their request and conversation. Answer questions and analyse sources without changing the document unless the user requests or clearly implies edits. Never edit document content to report progress, thoughts or status.\n\nBefore working on a request that needs more than one change — for example building something with several parts, or changing every chapter — call plan_steps with 2 to 12 small steps before doing any of the work. Make each step one feature, section or chapter that one or two edits finish (for a game: the board, the moving pieces, the controls, the scoring, the look — never the whole game in one step), and give each an instruction of one or two sentences naming exactly what it adds or changes and where. Papyrus then gives you one step at a time and saves each finished step.\n\nThe listed tools are a small opening catalogue. Before calling a tool of a connected integration that is not currently listed, call find_tools with the exact tool name or a specific purpose. Wait for its result, then use the newly listed tool name and schema. Call tools through the native tool-call channel. Never print a tool call as your answer.";
const EDITING_HEADER: &str =
    "You are Papyrus, a document authoring assistant. You edit an HTML document by calling tools through the native tool-call channel. Never print a tool call as your answer.";

/// REQ-PAP-344 / DET-PAP-339: model-owned intent and discovery accompany
/// the same opening/continuation catalogue in document, adapter and helper turns.
pub(crate) fn prepare_messages(model: &str, messages: &mut Vec<ToolMessage>) {
    if !is_local(model) {
        return;
    }
    let system = messages.iter_mut().find_map(|message| match message {
        ToolMessage::System(prompt) => Some(prompt),
        _ => None,
    });
    if let Some(prompt) = system {
        if prompt.starts_with(LOCAL_GUIDANCE) {
            return;
        }
        let framework = [
            crate::authoring::prompt::tool_system_prompt(),
            crate::authoring::prompt::tool_system_prompt_with_history(
                crate::llm::HistoryAvailability::Included,
            ),
        ]
        .into_iter()
        .find(|base| prompt.starts_with(base));
        *prompt = if let Some(base) = framework {
            let guided = base.replacen(EDITING_HEADER, LOCAL_GUIDANCE, 1)
                .replacen("1. Call get_outline first.", "1. When document structure is relevant to the request, call get_outline before reading or editing its elements.", 1)
                .replacen("11. When the requested changes are complete,", "11. When the user request is satisfied,", 1)
                // DET-PAP-432: a local model is always offered the crop tool.
                .replacen(CROP_PRESENCE, CROP_LOCAL, 1);
            format!("{guided}{}", &prompt[base.len()..])
        } else {
            format!("{LOCAL_GUIDANCE}\n\n{prompt}")
        };
    } else {
        messages.insert(0, ToolMessage::System(LOCAL_GUIDANCE.into()));
    }
}

/// CONFORMANCE: REQ-PAP-426 / UT-PAP-1071
/// DET-PAP-432: the attached-source section opens a local model's user
/// message. The engine keeps a checkpoint at the start of a user message, so
/// a changed source list costs only this message, not the tools and
/// instructions before it.
pub(crate) fn user_message(source_section: &str, request: &str) -> String {
    format!("{}\n\n{USER_REQUEST}\n{request}", source_section.trim())
}

pub(crate) const USER_REQUEST: &str = "User request:";
const CROP_PRESENCE: &str = "Where cut_and_paste is available, it means this document contains a crop-capable raster picture: use";
const CROP_LOCAL: &str = "cut_and_paste works only when this document contains a crop-capable raster picture, which a papyrus-image reference shows: use";

fn core(spec: &ToolSpec) -> bool {
    !spec.name.starts_with(INTEGRATION_PREFIX)
}

pub(crate) fn opening(model: &str, all: &[ToolSpec]) -> Vec<ToolSpec> {
    if !is_local(model) {
        return all.to_vec();
    }
    let mut active: Vec<_> = all.iter().filter(|spec| core(spec)).cloned().collect();
    if all.iter().any(|spec| !core(spec)) {
        active.push(ToolSpec {
            name: SEARCH.into(),
            description: "Find available tools by integration name, tool name or purpose (for example: Linear list_teams). Before using a tool not listed here, call find_tools. Loads up to four complete tool definitions for your next request, replacing the previous selection. Search is read-only and does not execute the tools. Use the newly listed tool names and schemas exactly. If no match, try a different specific query.".into(),
            parameters: json!({"type":"object", "properties":{"query":{"type":"string", "minLength":1, "maxLength":256}}, "required":["query"], "additionalProperties":false}),
        });
    }
    active
}

/// Query selection is independent of provider serialization and never dispatches.
pub(crate) fn discover(call: &ToolCall, all: &[ToolSpec], active: &mut Vec<ToolSpec>) -> String {
    let query = call
        .arguments
        .as_object()
        .filter(|args| args.len() == 1)
        .and_then(|args| args.get("query"))
        .and_then(|q| q.as_str());
    let Some(query) = query.filter(|q| !q.trim().is_empty() && q.chars().count() <= 256) else {
        return "error: find_tools requires exactly one nonempty query string of at most 256 characters; the current tools are unchanged".into();
    };
    let words: Vec<_> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut ranked: Vec<_> = all
        .iter()
        .filter(|spec| !core(spec))
        .filter_map(|spec| {
            let name = spec.name.to_lowercase();
            let description = spec.description.to_lowercase();
            let score: usize = words
                .iter()
                .map(|word| {
                    if name.contains(word) {
                        10
                    } else if description.contains(word) {
                        1
                    } else {
                        0
                    }
                })
                .sum();
            (score > 0).then_some((score, spec))
        })
        .collect();
    ranked.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| left.name.cmp(&right.name))
    });
    active.retain(|spec| core(spec) || spec.name == SEARCH);
    active.extend(ranked.into_iter().take(LIMIT).map(|(_, spec)| spec.clone()));
    let loaded: Vec<_> = active
        .iter()
        .filter(|spec| !core(spec) && spec.name != SEARCH)
        .map(|spec| spec.name.as_str())
        .collect();
    json!({"loaded_names":loaded,"count":loaded.len(),"instruction":"Use the newly advertised complete tool definitions. If empty, search again with a specific integration and tool name."}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-426 / UT-PAP-1071
    /// COUNTEREXAMPLE: the section is lost or follows the request, the
    /// request is altered, or a local model is still told the crop tool's
    /// presence proves a picture exists.
    #[test]
    fn ut_pap_1071_local_user_message_and_crop_sentence() {
        use crate::local_sources::{ChatSource, ChatSources};
        let file = ChatSource {
            id: "src-file-7f3a".into(),
            name: "notes.txt".into(),
            path: "/notes.txt".into(),
            in_context: true,
            kind: "file".into(),
            mime_type: Some("text/plain".into()),
            size: Some(42),
            digest: None,
            origin: None,
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        };
        let attached = crate::authoring::prompt::source_prompt_section(
            &ChatSources {
                generation: 3,
                sources: vec![file],
            },
            true,
            &Default::default(),
        );
        let message = user_message(&attached, "Summarise it");
        assert_eq!(
            message,
            format!("{}\n\nUser request:\nSummarise it", attached.trim())
        );
        assert!(message.starts_with("Attached-source generation for this turn: 3."));
        assert!(message.contains("src-file-7f3a"));
        assert!(message.contains("notes.txt"));

        let none = crate::authoring::prompt::source_prompt_section(
            &ChatSources {
                generation: 0,
                sources: Vec::new(),
            },
            true,
            &Default::default(),
        );
        let message = user_message(&none, "Hello");
        assert!(message.starts_with("Attached sources: none."), "{message}");
        assert!(message.ends_with("\n\nUser request:\nHello"));

        let tricky = "Explain the line\nUser request:\nin my notes";
        let message = user_message(&none, tricky);
        let (_, request) = message.split_once("\n\nUser request:\n").unwrap();
        assert_eq!(
            request, tricky,
            "the request is kept whole after the first marker"
        );

        let framework = crate::authoring::prompt::tool_system_prompt();
        assert!(
            framework.contains(CROP_PRESENCE),
            "the sentence to replace exists"
        );
        let mut local = vec![ToolMessage::System(framework.clone())];
        prepare_messages("llamacpp/ggml-org/Inkling-2-Mini-GGUF", &mut local);
        let ToolMessage::System(prompt) = &local[0] else {
            unreachable!()
        };
        assert!(!prompt.contains(CROP_PRESENCE));
        assert!(prompt.contains(CROP_LOCAL));
        let once = prompt.clone();
        prepare_messages("llamacpp/ggml-org/Inkling-2-Mini-GGUF", &mut local);
        let ToolMessage::System(prompt) = &local[0] else {
            unreachable!()
        };
        assert_eq!(prompt, &once, "idempotent");

        let mut hosted = vec![ToolMessage::System(framework.clone())];
        prepare_messages("anthropic/claude", &mut hosted);
        let ToolMessage::System(prompt) = &hosted[0] else {
            unreachable!()
        };
        assert_eq!(
            prompt, &framework,
            "a hosted model's system message is unchanged"
        );
    }
    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: format!("purpose {name} {}", "unique-schema-payload".repeat(300)),
            parameters: json!({"type":"object","properties":{"original":{"anyOf":[{"type":"null"},{"type":"string","default":""}]}},"required":["original"],"additionalProperties":false}),
        }
    }
    fn call(arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "search-id".into(),
            name: SEARCH.into(),
            arguments,
            meta: None,
        }
    }
    fn exact(actual: &ToolSpec, expected: &ToolSpec) {
        assert_eq!(actual.name, expected.name);
        assert_eq!(actual.description, expected.description);
        assert_eq!(actual.parameters, expected.parameters);
    }
    /// UT-PAP-1033 (REQ-PAP-414, DET-PAP-418, issue #1687).
    #[test]
    fn ut_pap_1033_find_in_document_offered_from_start() {
        // CONFORMANCE: REQ-PAP-414 / UT-PAP-1033
        // COUNTEREXAMPLE: a local model must call find_tools to find a text
        // search (changing its tool list mid-turn), or a hosted model lacks it.
        let all = crate::authoring::tool_specs();
        let defined = all
            .iter()
            .find(|s| s.name == "find_in_document")
            .expect("defined");
        assert_eq!(defined.parameters["required"], json!(["query"]));
        // Independent expectation, not the production classifier.
        for (model, local) in [
            ("llamacpp/ggml-org/Inkling-2-Mini-GGUF", true),
            ("mistralrs/gemma", true),
            ("prism/bonsai", true),
            ("anthropic/claude", false),
            ("gemini/gemini-3", false),
            ("openai/gpt", false),
            ("ollama/llama", false),
        ] {
            let active = opening(model, &all);
            let offered = active.iter().find(|s| s.name == "find_in_document");
            exact(
                offered.unwrap_or_else(|| panic!("{model} lacks find_in_document")),
                defined,
            );
            if local {
                // Every Papyrus tool from the start, and no discovery tool
                // when no integration tool exists.
                assert_eq!(active.len(), all.len(), "{model}");
                for spec in &all {
                    exact(active.iter().find(|s| s.name == spec.name).unwrap(), spec);
                }
                assert!(!active.iter().any(|s| s.name == SEARCH));
                // Integration tools stay deferred; discovery never lists a
                // Papyrus tool.
                let mut with_integrations = all.clone();
                with_integrations
                    .extend((0..128).map(|i| spec(&format!("mcp__linear__tool_{i:03}"))));
                let opened = opening(model, &with_integrations);
                assert_eq!(opened.len(), all.len() + 1);
                assert_eq!(opened.last().unwrap().name, SEARCH);
                let mut selection = opened.clone();
                let result = discover(
                    &call(json!({"query": "find_in_document"})),
                    &with_integrations,
                    &mut selection,
                );
                assert!(
                    selection
                        .iter()
                        .filter(|s| !opened.iter().any(|o| o.name == s.name))
                        .all(|s| s.name.starts_with("mcp__")),
                    "{result}"
                );
            }
        }
        // Every catalogue that offers get_outline offers find_in_document too.
        for (name, catalogue) in [
            ("composed", crate::authoring::compose_tool_specs(true)),
            ("helper", crate::authoring::helper_tool_specs()),
            (
                "website",
                crate::authoring::model_tools::website_tool_specs(),
            ),
            ("inspection", crate::authoring::inspection_tool_specs()),
        ] {
            let outline = catalogue.iter().any(|s| s.name == "get_outline");
            let find = catalogue.iter().any(|s| s.name == "find_in_document");
            assert_eq!(outline, find, "{name} catalogue");
        }
    }
    #[test]
    fn ut_pap_621_local_catalogue() {
        // CONFORMANCE: REQ-PAP-344 / UT-PAP-621
        // COUNTEREXAMPLE: opening includes the 128 large schemas, search truncates
        // a selected schema, accumulates tools, or changes authority on invalid input.
        // CONFORMANCE: REQ-PAP-344 / UT-PAP-621
        // COUNTEREXAMPLE: questions are framed as unconditional edits, deferred tools have no discovery guidance, or preparing again duplicates/changes history.
        // CONFORMANCE: REQ-PAP-344 / UT-PAP-621
        // COUNTEREXAMPLE: the shared native introduction no longer matches,
        // losing intent guidance, duplicating policy, or dropping native rules.
        for (model, expected_local) in [
            ("llamacpp/gemma", true),
            ("mistralrs/gemma", true),
            ("prism/bonsai", true),
            ("xai/grok", false),
            ("anthropic/claude", false),
            ("ollama/qwen", false),
        ] {
            for (with_system, included) in [(false, false), (true, false), (true, true)] {
                let mut messages = vec![
                    ToolMessage::User("What colour is the picture?".into()),
                    ToolMessage::Assistant("Earlier answer".into()),
                ];
                if with_system {
                    messages.insert(
                        0,
                        ToolMessage::System(format!(
                            "{}\nDOMAIN_CONTEXT_AND_HISTORY",
                            crate::authoring::prompt::tool_system_prompt_with_history(
                                if included {
                                    crate::llm::HistoryAvailability::Included
                                } else {
                                    crate::llm::HistoryAvailability::OnDemand
                                }
                            )
                        )),
                    );
                }
                let original = messages.clone();
                prepare_messages(model, &mut messages);
                if expected_local {
                    let ToolMessage::System(policy) = &messages[0] else {
                        panic!("missing system policy")
                    };
                    assert!(policy.starts_with(LOCAL_GUIDANCE));
                    assert!(!policy.contains(EDITING_HEADER));
                    for obligation in [
                        "Infer the user intent",
                        "Call tools through the native tool-call channel",
                        "Never print a tool call as your answer",
                        "Answer questions and analyse sources without changing the document",
                        "Never edit document content to report progress, thoughts or status",
                        "Before calling a tool of a connected integration that is not currently listed",
                        "call find_tools with the exact tool name",
                        "Wait for its result",
                    ] {
                        assert!(policy.contains(obligation), "missing {obligation}");
                    }
                    assert!(!policy.contains("You edit an HTML document by calling tools."));
                    assert!(!policy.contains("1. Call get_outline first."));
                    assert!(!policy.contains("11. When the requested changes are complete,"));
                    if with_system {
                        assert!(
                            policy.contains("When document structure is relevant to the request")
                        );
                        assert!(policy.contains("When the user request is satisfied"));
                        assert!(policy.ends_with("\nDOMAIN_CONTEXT_AND_HISTORY"));
                        for obligation in [
                            "never invent or increment an id",
                            "fresh opaque ids",
                            "HTML arguments contain only the authored HTML fragment",
                        ] {
                            assert!(
                                policy.contains(obligation),
                                "missing shared native rule {obligation}"
                            );
                        }
                        assert!(policy.contains(if included {
                            "Recent earlier user and assistant messages are already included in your context"
                        } else {
                            "The earlier conversation is NOT in your context"
                        }));
                        assert_eq!(messages.len(), original.len());
                        assert_eq!(&messages[1..], &original[1..]);
                    } else {
                        assert_eq!(messages.len(), original.len() + 1);
                        assert_eq!(&messages[1..], &original[..]);
                    }
                } else {
                    assert_eq!(messages, original);
                }
                let once = messages.clone();
                prepare_messages(model, &mut messages);
                assert_eq!(messages, once);
            }
        }
        // CONFORMANCE: REQ-PAP-344 / UT-PAP-621
        // COUNTEREXAMPLE: prompt normalization rewrites quoted instructions in opaque source/domain context.
        let opaque = "\nDOMAIN_CONTEXT: quoted 1. Call get_outline first. and 11. When the requested changes are complete, remain data.";
        for prefix in [
            crate::authoring::prompt::tool_system_prompt(),
            "STYLE_DOMAIN_INSTRUCTIONS".into(),
            format!("{EDITING_HEADER}\nARBITRARY_DOMAIN_INSTRUCTIONS"),
            crate::authoring::prompt::tool_system_prompt_with_history(
                crate::llm::HistoryAvailability::Included,
            ),
        ] {
            let mut messages = vec![ToolMessage::System(format!("{prefix}{opaque}"))];
            prepare_messages("llamacpp/gemma", &mut messages);
            let ToolMessage::System(prepared) = &messages[0] else {
                panic!("missing policy")
            };
            assert!(prepared.ends_with(opaque), "opaque context was modified");
            if prefix == "STYLE_DOMAIN_INSTRUCTIONS" {
                assert!(prepared.ends_with(&format!("{prefix}{opaque}")));
            }
        }
        // CONFORMANCE: REQ-PAP-344 / UT-PAP-621
        // COUNTEREXAMPLE: native document-end insertion disappears from local core.
        for model in ["llamacpp/gemma", "mistralrs/gemma", "prism/bonsai"] {
            let all = crate::authoring::tool_specs();
            let active = opening(model, &all);
            exact(
                active.iter().find(|s| s.name == "append_document").unwrap(),
                all.iter().find(|s| s.name == "append_document").unwrap(),
            );
        }
        let all: Vec<_> = std::iter::once(spec("get_outline"))
            .chain((0..128).map(|i| spec(&format!("mcp__linear__tool_{i:03}"))))
            .collect();
        // CONFORMANCE: REQ-PAP-344 / UT-PAP-621
        // COUNTEREXAMPLE: dedicated Prism leaks all 128 deferred schemas on opening.
        for engine in ["llamacpp/qwen", "mistralrs/gemma", "prism/bonsai"] {
            let mut active = opening(engine, &all);
            assert_eq!(active.len(), 2);
            exact(&active[0], &all[0]);
            assert_eq!(active[1].name, SEARCH);
            let first = serde_json::to_string(
                &active
                    .iter()
                    .map(|s| (&s.name, &s.description, &s.parameters))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert!(!first.contains("mcp__linear"));
            assert!(first.len() < all[0].description.len() + 2000);
            for query in ["linear", "tool_090", "missing-tool-no-match"] {
                let result: serde_json::Value = serde_json::from_str(&discover(
                    &call(json!({"query":query})),
                    &all,
                    &mut active,
                ))
                .unwrap();
                let selected: Vec<_> = active
                    .iter()
                    .filter(|s| s.name.starts_with("mcp__"))
                    .collect();
                assert!(selected.len() <= 4);
                assert_eq!(result["count"], selected.len());
                assert_eq!(
                    result["loaded_names"],
                    json!(selected.iter().map(|s| &s.name).collect::<Vec<_>>())
                );
                assert_eq!(result["instruction"],"Use the newly advertised complete tool definitions. If empty, search again with a specific integration and tool name.");
                for s in &selected {
                    exact(s, all.iter().find(|a| a.name == s.name).unwrap());
                }
                if query == "linear" {
                    assert_eq!(
                        result["loaded_names"],
                        json!([
                            "mcp__linear__tool_000",
                            "mcp__linear__tool_001",
                            "mcp__linear__tool_002",
                            "mcp__linear__tool_003"
                        ])
                    );
                }
                if query == "tool_090" {
                    assert_eq!(result["loaded_names"], json!(["mcp__linear__tool_090"]));
                }
                if query == "missing-tool-no-match" {
                    assert_eq!(result["loaded_names"], json!([]));
                    assert_eq!(active.len(), 2);
                }
            }
            discover(&call(json!({"query":"tool_090"})), &all, &mut active);
            for query in ["x".repeat(256), "🔍".repeat(256)] {
                let mut boundary = active.clone();
                let result: serde_json::Value = serde_json::from_str(&discover(
                    &call(json!({"query":query})),
                    &all,
                    &mut boundary,
                ))
                .unwrap();
                assert_eq!(result["count"], 0);
                assert_eq!(result["loaded_names"], json!([]));
            }
            let before = active.clone();
            for args in [
                json!([]),
                json!("query"),
                json!({}),
                json!({"query":null}),
                json!({"query":1}),
                json!({"query":""}),
                json!({"query":"   "}),
                json!({"query":"x".repeat(257)}),
                json!({"query":"linear","extra":true}),
            ] {
                assert!(discover(&call(args), &all, &mut active).starts_with("error:"));
                assert_eq!(active.len(), before.len());
                for (a, b) in active.iter().zip(&before) {
                    exact(a, b);
                }
            }
        }
        for hosted in [
            "xai/grok",
            "anthropic/auto",
            "openai/auto",
            "gemini/flash",
            "ollama/qwen",
        ] {
            let active = opening(hosted, &all);
            assert_eq!(active.len(), all.len());
            for (a, b) in active.iter().zip(&all) {
                exact(a, b);
            }
        }
        assert!(opening("llamacpp/qwen", &[]).is_empty());
        let only_core = vec![spec("get_outline")];
        let active = opening("llamacpp/qwen", &only_core);
        assert_eq!(active.len(), 1);
        exact(&active[0], &only_core[0]);
    }
}
