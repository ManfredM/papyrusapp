//! REQ-PAP-344 / DET-PAP-339 & REQ-PAP-455 / DET-PAP-479: lossless definitions
//! stay outside opening prompts via cache-safe `find_tools` + `call_tool`.
use crate::llm::{ToolCall, ToolMessage, ToolSpec};
use serde_json::json;
use std::collections::HashSet;

pub(crate) const SEARCH: &str = "find_tools";
pub(crate) const CALL_TOOL: &str = "call_tool";
const INTEGRATION_PREFIX: &str = "mcp__";
const LIMIT: usize = 4;

pub(crate) fn is_local(name: &str) -> bool {
    name.starts_with("llamacpp/") || name.starts_with("mistralrs/") || name.starts_with("prism/")
}

/// REQ-PAP-455 / DET-PAP-479 (issue #2152): every non-OpenAI tool-loop provider
/// uses the immutable progressive-disclosure opening catalogue.
pub(crate) fn uses_progressive_catalogue(name: &str) -> bool {
    !name.starts_with("openai/")
}

const LOCAL_GUIDANCE: &str = "You are Papyrus, an assistant for inspecting, discussing and creating documents. Infer the user intent from their request and conversation. Answer questions and analyse sources without changing the document unless the user requests or clearly implies edits. The currently open document's content is not included in your context; read it with get_outline, find_in_document, and read_element whenever the user asks about or works on it. Never edit document content to report progress, thoughts or status. When a request is genuinely ambiguous or offers meaningful choices before proceeding, you may call ask_user to ask 1 to 6 short structured questions.\n\nThe listed tools are a compact opening catalogue. Before calling a tool not currently listed (specialized Papyrus tools or connected integrations), call find_tools with the tool name or purpose, then invoke it via call_tool(name, arguments). Call tools through the native tool-call channel. Never print a tool call as your answer.";
const EDITING_HEADER: &str =
    "You are Papyrus, a document authoring assistant. You edit an HTML document by calling tools through the native tool-call channel. Never print a tool call as your answer.";

/// REQ-PAP-344 / DET-PAP-339 & REQ-PAP-455 / DET-PAP-479: model-owned intent
/// and discovery accompany local openings/continuations without duplicating the
/// shared progressive opening prompt.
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
        let compact_opening = [
            crate::authoring::prompt::tool_system_prompt(),
            crate::authoring::prompt::tool_system_prompt_with_history(
                crate::llm::HistoryAvailability::Included,
            ),
        ]
        .into_iter()
        .any(|base| prompt.starts_with(&base));
        if compact_opening {
            if prompt.contains(CROP_PRESENCE) {
                *prompt = prompt.replacen(CROP_PRESENCE, CROP_LOCAL, 1);
            }
            return;
        }
        if prompt.starts_with(EDITING_HEADER) {
            let guided = prompt.replacen(EDITING_HEADER, LOCAL_GUIDANCE, 1).replacen(
                CROP_PRESENCE,
                CROP_LOCAL,
                1,
            );
            *prompt = guided;
        } else {
            *prompt = format!("{LOCAL_GUIDANCE}\n\n{prompt}");
        }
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

pub(crate) fn is_deferred(spec: &ToolSpec) -> bool {
    spec.name.starts_with(INTEGRATION_PREFIX)
        || matches!(
            spec.name.as_str(),
            "inspect_style"
                | "list_components"
                | "read_component"
                | "apply_design"
                | "set_reader_access"
                | "rename_document"
                | "create_document"
                | "find_library_documents"
                | "attach_library_source"
                | "open_document"
                | "set_document_state"
                | "plan_steps"
                | "prepare_listening"
                | "cut_and_paste"
                | "insert_image"
                | "insert_image_from_url"
                | "generate_illustration"
                | "view_image"
                | "scroll_document"
                | "inspect_viewport"
                | "screenshot_document"
                | "open_website"
                | "inspect_website"
                | "search_library"
                | "read_library_context"
                | "list_versions"
                | "compare_versions"
                | "create_version"
        )
}

pub(crate) fn opening(model: &str, all: &[ToolSpec]) -> Vec<ToolSpec> {
    if !uses_progressive_catalogue(model) {
        return all.to_vec();
    }
    let mut active: Vec<_> = all
        .iter()
        .filter(|spec| !is_deferred(spec))
        .cloned()
        .collect();
    if all.iter().any(|spec| spec.name == "get_outline")
        && !active
            .iter()
            .any(|spec| spec.name == crate::authoring::guides::TOOL)
    {
        active.push(super::guides::spec());
    }
    if all.iter().any(is_deferred) {
        active.push(ToolSpec {
            name: SEARCH.into(),
            description: "Load schemas for additional Papyrus or connected integration capabilities (permissions/reader access, rename, creating a new document with a starting prompt, finding/attaching/opening existing library documents, listing/comparing/creating document versions, document state, styles/components, design switching, images, layout/viewport/screenshots, web browser, planning, listening, Library search, mcp__* integrations). Returns complete definitions here so you can invoke them via call_tool without mutating the tool list.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "minLength": 1, "maxLength": 256 }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        });
        active.push(ToolSpec {
            name: CALL_TOOL.into(),
            description: "Invoke any capability discovered with find_tools by exact tool name and JSON arguments object.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "exact deferred tool name from find_tools" },
                    "arguments": { "type": "object", "description": "arguments matching that tool's parameters" }
                },
                "required": ["name", "arguments"],
                "additionalProperties": false
            }),
        });
    }
    active
}

fn synonym_bonus(word: &str, name: &str) -> usize {
    let hit = match word {
        "lock" | "unlock" | "permission" | "permissions" | "reader" | "recipient"
        | "recipients" => name == "set_reader_access",
        "title" | "rename" => name == "rename_document",
        "create" | "new" | "spawn" => name == "create_document",
        "handoff" | "handover" => matches!(name, "create_document" | "open_document"),
        "find" | "lookup" | "list" | "documents" => name == "find_library_documents",
        "existing" => matches!(name, "find_library_documents" | "open_document"),
        "attach" | "context" | "reference" | "source" | "sources" => {
            name == "attach_library_source"
        }
        "open" | "switch" | "delegate" | "background" => name == "open_document",
        "component" | "components" | "style" | "styles" | "css" | "info-box" | "callout" => {
            name == "inspect_style"
        }
        "design" | "theme" => matches!(name, "apply_design" | "inspect_style"),
        "crop" => name == "cut_and_paste",
        "image" | "images" | "illustration" | "picture" => matches!(
            name,
            "insert_image"
                | "insert_image_from_url"
                | "generate_illustration"
                | "cut_and_paste"
                | "view_image"
        ),
        "browser" | "web" | "website" | "url" => {
            matches!(name, "open_website" | "inspect_website")
        }
        "viewport" | "layout" | "scroll" => {
            matches!(
                name,
                "inspect_viewport" | "scroll_document" | "screenshot_document"
            )
        }
        "screenshot" => matches!(
            name,
            "screenshot_document" | "open_website" | "inspect_website"
        ),
        "plan" | "steps" => name == "plan_steps",
        "listen" | "listening" | "mic" | "microphone" => name == "prepare_listening",
        "state" => name == "set_document_state",
        "library" => matches!(
            name,
            "search_library"
                | "read_library_context"
                | "find_library_documents"
                | "attach_library_source"
        ),
        "version" | "versions" | "history" | "diff" | "compare" | "changes" => {
            matches!(
                name,
                "list_versions" | "compare_versions" | "create_version"
            )
        }
        "publish" | "snapshot" | "sign" | "freeze" => name == "create_version",
        _ => false,
    };
    if hit {
        5
    } else {
        0
    }
}

fn description_before_schema(description_lower: &str) -> &str {
    description_lower
        .split_once("original mcp input schema:")
        .map_or(description_lower, |(before, _)| before)
}

fn mcp_original_identity(description_lower: &str) -> Option<(&str, &str)> {
    let line = description_before_schema(description_lower)
        .lines()
        .find(|line| line.starts_with("mcp server: "))?;
    let rest = line.strip_prefix("mcp server: ")?;
    let (server, tool) = rest.split_once(" · tool: ")?;
    Some((server.trim(), tool.trim()))
}

fn mcp_plugin_context(description_lower: &str) -> Option<&str> {
    let line = description_before_schema(description_lower)
        .lines()
        .find(|line| line.starts_with("plugin: "))?;
    Some(line.strip_prefix("plugin: ")?.trim())
}

/// Cache-safe discovery: returns complete matching definitions in the tool
/// result while leaving `active_specs` untouched for the whole turn/session.
pub(crate) fn discover(
    call: &ToolCall,
    all: &[ToolSpec],
    discovered: &mut HashSet<String>,
) -> String {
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
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    let allow_legacy_component_aliases = words
        .iter()
        .any(|w| w.contains("list_components") || w.contains("read_component"));
    let mut ranked: Vec<_> = all
        .iter()
        .filter(|spec| is_deferred(spec))
        .filter(|spec| {
            allow_legacy_component_aliases
                || !matches!(spec.name.as_str(), "list_components" | "read_component")
        })
        .filter_map(|spec| {
            let name = spec.name.to_lowercase();
            let description = spec.description.to_lowercase();
            let mcp_identity = if spec.name.starts_with(INTEGRATION_PREFIX) {
                mcp_original_identity(&description)
            } else {
                None
            };
            let mcp_plugin = if spec.name.starts_with(INTEGRATION_PREFIX) {
                mcp_plugin_context(&description)
            } else {
                None
            };
            let score: usize = words
                .iter()
                .map(|word| {
                    let base = if name.contains(word)
                        || mcp_identity.is_some_and(|(server, tool)| {
                            server.contains(word) || tool.contains(word)
                        }) {
                        10
                    } else if mcp_plugin.is_some_and(|plugin| plugin.contains(word)) {
                        5
                    } else if description.contains(word) {
                        1
                    } else {
                        0
                    };
                    base + synonym_bonus(word, &name)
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
    let selected: Vec<&ToolSpec> = ranked
        .into_iter()
        .take(LIMIT)
        .map(|(_, spec)| spec)
        .collect();
    for spec in &selected {
        discovered.insert(spec.name.clone());
    }
    let loaded_tools: Vec<_> = selected
        .iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "description": spec.description,
                "parameters": spec.parameters,
            })
        })
        .collect();
    let loaded_names: Vec<_> = selected.iter().map(|spec| spec.name.as_str()).collect();
    json!({
        "loaded_tools": loaded_tools,
        "loaded_names": loaded_names,
        "count": loaded_names.len(),
        "instruction": "Invoke any loaded tool via call_tool(name=..., arguments={...}). If empty, search again with a specific name or purpose."
    })
    .to_string()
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
        // CONFORMANCE: REQ-PAP-426 / UT-PAP-1071
        // COUNTEREXAMPLE: the empty-sources prefix unconditionally tells the
        // model to ask for `@`/attachments before reading the open document.
        assert!(!message.contains("Attached sources: none. Ask the user to"));
        assert!(message.contains("The currently open document's content is not pasted here"));
        assert!(message.contains("get_outline"));
        assert!(message.contains("find_in_document"));
        assert!(message.contains("read_element"));
        assert!(message.contains("Only if the requested material is not in the open document"));
        assert!(message.ends_with("\n\nUser request:\nHello"));

        let tricky = "Explain the line\nUser request:\nin my notes";
        let message = user_message(&none, tricky);
        let (_, request) = message.split_once("\n\nUser request:\n").unwrap();
        assert_eq!(
            request, tricky,
            "the request is kept whole after the first marker"
        );

        let framework = crate::authoring::prompt::tool_system_prompt();
        let mut local_compact = vec![ToolMessage::System(framework.clone())];
        prepare_messages("llamacpp/ggml-org/Inkling-2-Mini-GGUF", &mut local_compact);
        assert_eq!(
            local_compact[0],
            ToolMessage::System(framework.clone()),
            "compact progressive opening avoids duplicating local guidance"
        );
        prepare_messages("llamacpp/ggml-org/Inkling-2-Mini-GGUF", &mut local_compact);
        assert_eq!(
            local_compact[0],
            ToolMessage::System(framework.clone()),
            "idempotent"
        );

        let guide_hosted = crate::authoring::guides::guide_for("images-and-media", false).unwrap();
        let guide_local = crate::authoring::guides::guide_for("images-and-media", true).unwrap();
        assert!(guide_hosted.contains(CROP_PRESENCE));
        assert!(!guide_local.contains(CROP_PRESENCE));
        assert!(guide_local.contains(CROP_LOCAL));

        let legacy = format!("{EDITING_HEADER}\n\n{CROP_PRESENCE} the handle.");
        let mut local = vec![ToolMessage::System(legacy.clone())];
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

        let mut hosted = vec![ToolMessage::System(legacy.clone())];
        prepare_messages("anthropic/claude", &mut hosted);
        let ToolMessage::System(prompt) = &hosted[0] else {
            unreachable!()
        };
        assert_eq!(
            prompt, &legacy,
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
        for (model, progressive) in [
            ("llamacpp/ggml-org/Inkling-2-Mini-GGUF", true),
            ("mistralrs/gemma", true),
            ("prism/bonsai", true),
            ("anthropic/claude", true),
            ("gemini/gemini-3", true),
            ("ollama/llama", true),
            ("openai/gpt", false),
        ] {
            let active = opening(model, &all);
            let offered = active.iter().find(|s| s.name == "find_in_document");
            exact(
                offered.unwrap_or_else(|| panic!("{model} lacks find_in_document")),
                defined,
            );
            if progressive {
                // Non-deferred tools + read_guide + find_tools + call_tool stay immutable;
                // deferred tools (including mcp__ and specialized Papyrus tools) stay outside opening.
                assert!(
                    active
                        .iter()
                        .any(|s| s.name == crate::authoring::guides::TOOL),
                    "{model}"
                );
                assert!(active.iter().any(|s| s.name == SEARCH), "{model}");
                assert!(active.iter().any(|s| s.name == CALL_TOOL), "{model}");
                assert!(
                    active.iter().all(|s| !is_deferred(s)),
                    "{model} leaked deferred tool into opening"
                );
                let mut with_integrations = all.clone();
                with_integrations
                    .extend((0..128).map(|i| spec(&format!("mcp__linear__tool_{i:03}"))));
                let opened = opening(model, &with_integrations);
                assert_eq!(
                    opened.len(),
                    active.len(),
                    "{model} opening grew with integrations"
                );
                let mut discovered = HashSet::new();
                let result = discover(
                    &call(json!({"query": "find_in_document"})),
                    &with_integrations,
                    &mut discovered,
                );
                assert!(
                    !result.contains("\"name\":\"find_in_document\"")
                        && !result.contains("\"name\": \"find_in_document\""),
                    "{result}"
                );
                let reordered = opening(model, &with_integrations);
                assert_eq!(opened.len(), reordered.len());
                for (a, b) in opened.iter().zip(&reordered) {
                    exact(a, b);
                }
            } else {
                assert_eq!(active.len(), all.len(), "{model}");
                for spec in &all {
                    exact(active.iter().find(|s| s.name == spec.name).unwrap(), spec);
                }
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
                    assert!(!policy.contains(EDITING_HEADER));
                    assert!(
                        policy.contains("find_tools") && policy.contains("call_tool"),
                        "missing discovery/call_tool guidance: {policy}"
                    );
                    if with_system {
                        assert!(!policy.starts_with(LOCAL_GUIDANCE), "should not duplicate");
                        assert!(policy.ends_with("\nDOMAIN_CONTEXT_AND_HISTORY"));
                        assert!(policy.contains("open document"));
                        assert!(policy.contains("get_outline"));
                        assert!(policy.contains("find_in_document"));
                        assert!(policy.contains("read_element"));
                        assert!(policy.contains(if included {
                            "Recent earlier user and assistant messages are already included in your context"
                        } else {
                            "The earlier conversation is NOT in your context"
                        }));
                        assert_eq!(messages.len(), original.len());
                        assert_eq!(&messages[1..], &original[1..]);
                    } else {
                        assert!(policy.starts_with(LOCAL_GUIDANCE));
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
        // COUNTEREXAMPLE: native document-end insertion disappears from core opening.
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
        // COUNTEREXAMPLE: Prism leaks 128 deferred schemas or mutates active_specs on discovery.
        for engine in [
            "llamacpp/qwen",
            "mistralrs/gemma",
            "prism/bonsai",
            "xai/grok",
            "anthropic/auto",
            "gemini/flash",
            "ollama/qwen",
        ] {
            let active = opening(engine, &all);
            assert_eq!(active.len(), 4);
            exact(&active[0], &all[0]);
            assert_eq!(active[1].name, crate::authoring::guides::TOOL);
            assert_eq!(active[2].name, SEARCH);
            assert_eq!(active[3].name, CALL_TOOL);
            let first = serde_json::to_string(
                &active
                    .iter()
                    .map(|s| (&s.name, &s.description, &s.parameters))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert!(!first.contains("mcp__linear"));
            assert!(first.len() < all[0].description.len() + 3000);
            let mut discovered = HashSet::new();
            for query in ["linear", "tool_090", "missing-tool-no-match"] {
                let result: serde_json::Value = serde_json::from_str(&discover(
                    &call(json!({"query":query})),
                    &all,
                    &mut discovered,
                ))
                .unwrap();
                let loaded_tools = result["loaded_tools"].as_array().unwrap();
                assert!(loaded_tools.len() <= 4);
                assert_eq!(result["count"], loaded_tools.len());
                assert_eq!(
                    result["loaded_names"],
                    json!(loaded_tools.iter().map(|s| &s["name"]).collect::<Vec<_>>())
                );
                assert_eq!(
                    result["instruction"],
                    "Invoke any loaded tool via call_tool(name=..., arguments={...}). If empty, search again with a specific name or purpose."
                );
                for s in loaded_tools {
                    let orig = all
                        .iter()
                        .find(|a| a.name == s["name"].as_str().unwrap())
                        .unwrap();
                    assert_eq!(s["description"], orig.description);
                    assert_eq!(s["parameters"], orig.parameters);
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
                }
                // Opening/active catalogue never mutated!
                let unchanged = opening(engine, &all);
                assert_eq!(active.len(), unchanged.len());
                for (a, b) in active.iter().zip(&unchanged) {
                    exact(a, b);
                }
            }
            for query in ["x".repeat(256), "🔍".repeat(256)] {
                let mut boundary = HashSet::new();
                let result: serde_json::Value = serde_json::from_str(&discover(
                    &call(json!({"query":query})),
                    &all,
                    &mut boundary,
                ))
                .unwrap();
                assert_eq!(result["count"], 0);
                assert_eq!(result["loaded_names"], json!([]));
            }
            let before = discovered.clone();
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
                assert!(discover(&call(args), &all, &mut discovered).starts_with("error:"));
                assert_eq!(discovered, before);
            }
        }
        let openai_active = opening("openai/auto", &all);
        assert_eq!(openai_active.len(), all.len());
        for (a, b) in openai_active.iter().zip(&all) {
            exact(a, b);
        }
        assert!(opening("llamacpp/qwen", &[]).is_empty());
        let only_core = vec![spec("get_outline")];
        let active = opening("llamacpp/qwen", &only_core);
        assert_eq!(active.len(), 2);
        exact(&active[0], &only_core[0]);
        assert_eq!(active[1].name, crate::authoring::guides::TOOL);
    }

    /// UT-PAP-1194 (issue #2151): empty-sources prefix and compact opening direct
    /// open-document inspection before requesting @ references.
    #[test]
    fn ut_pap_1194_empty_sources_directs_open_document_inspection() {
        // CONFORMANCE: REQ-PAP-426 / UT-PAP-1194
        // COUNTEREXAMPLE: an unattached local turn unconditionally tells
        // MedGemma 2 or MiniCPM-V 4.7 to ask for files, folders, or @
        // references before inspecting the open document, or local guidance
        // omits that open-document content is absent from context.
        let none = crate::authoring::prompt::source_prompt_section(
            &crate::local_sources::ChatSources::default(),
            true,
            &Default::default(),
        );
        for (model, request) in [
            (
                "llamacpp/ggml-org/medgemma-2-26B-A4B-it-GGUF",
                "Wie ist der Gesamtzustand des Patienten",
            ),
            (
                "llamacpp/openbmb/MiniCPM-V-4.7-35B-A3B-gguf",
                "Nutze die Tools um mir einen Gesamtstatus in zwei Sätzen zu geben",
            ),
        ] {
            let prompt_user = user_message(&none, request);
            assert!(
                prompt_user.starts_with("Attached sources: none."),
                "{prompt_user}"
            );
            assert!(!prompt_user.contains("Attached sources: none. Ask the user to"));
            assert!(prompt_user
                .contains("No external files, folders, or @-referenced documents are attached"));
            assert!(
                prompt_user.contains("The currently open document's content is not pasted here")
            );
            assert!(prompt_user.contains("get_outline"));
            assert!(prompt_user.contains("find_in_document"));
            assert!(prompt_user.contains("read_element"));
            assert!(
                prompt_user.contains("Only if the requested material is not in the open document")
            );
            assert!(prompt_user.ends_with(&format!("\n\nUser request:\n{request}")));

            let mut messages = vec![
                ToolMessage::System(crate::authoring::prompt::tool_system_prompt()),
                ToolMessage::User(prompt_user),
            ];
            prepare_messages(model, &mut messages);
            let ToolMessage::System(policy) = &messages[0] else {
                panic!("missing prepared system prompt")
            };
            assert!(
                policy.contains("The currently open document's content is NOT in your context"),
                "{policy}"
            );
            assert!(
                policy.contains("Whenever the request asks about the document's content or structure, inspect it with get_outline, find_in_document, and read_element"),
                "{policy}"
            );
            assert!(!policy.contains("1. Call get_outline first."));
        }
    }

    #[test]
    fn ut_pap_1196_immutable_opening_and_find_tools_schemas() {
        // CONFORMANCE: REQ-PAP-455 / UT-PAP-1196
        // COUNTEREXAMPLE: unattached document opening exceeds 15 tools, legacy aliases
        // shadow inspect_style, find_tools truncates schemas, or call_tool allows
        // meta-tool recursion or unauthorized tools outside `specs`.
        let mut base = crate::authoring::tool_specs();
        base.retain(|s| {
            !matches!(
                s.name.as_str(),
                "list_directory"
                    | "file_read"
                    | "line_count"
                    | "search_files"
                    | "use_skill"
                    | "read_skill_file"
                    | "plan_work"
                    | "assign_helpers"
                    | "list_helper_jobs"
                    | "read_report"
            )
        });
        base.push(crate::authoring::cut_and_paste_tool_spec());
        base.extend(crate::authoring::inspection_tool_specs());
        let with_sources = {
            let mut v = base.clone();
            v.extend(crate::authoring::tool_specs().into_iter().filter(|s| {
                matches!(
                    s.name.as_str(),
                    "list_directory" | "file_read" | "line_count" | "search_files"
                )
            }));
            v
        };

        for model in [
            "llamacpp/gemma",
            "mistralrs/gemma",
            "prism/bonsai",
            "gemini/gemini-4-hydrogen",
            "xai/grok-4.7",
            "anthropic/claude",
        ] {
            let unattached = opening(model, &base);
            assert_eq!(
                unattached.len(),
                16,
                "{model}: {:?}",
                unattached.iter().map(|s| &s.name).collect::<Vec<_>>()
            );
            let attached = opening(model, &with_sources);
            assert_eq!(attached.len(), 20, "{model}");
            assert!(!unattached.iter().any(|s| s.name == "cut_and_paste"));
        }
        assert_eq!(opening("openai/gpt-6", &base).len(), base.len());

        let mut discovered = HashSet::new();
        let comp: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "component info-box"})),
            &base,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(comp["loaded_names"], json!(["inspect_style"]));
        let legacy: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "list_components"})),
            &base,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(legacy["loaded_names"], json!(["list_components"]));

        // `call_tool` unwrapping validates authorization and forbids recursion.
        let valid_raw = ToolCall {
            id: "c1".into(),
            name: CALL_TOOL.into(),
            arguments: json!({"name": "rename_document", "arguments": {"title": "Next"}}),
            meta: None,
        };
        let unwrapped = crate::authoring::turn::unwrap_call_tool(&valid_raw, &base).unwrap();
        assert_eq!(unwrapped.name, "rename_document");
        assert_eq!(unwrapped.arguments, json!({"title": "Next"}));

        for bad_args in [
            json!("rename_document"),
            json!({"name": "rename_document"}),
            json!({"name": "", "arguments": {}}),
            json!({"name": "rename_document", "arguments": "str"}),
            json!({"name": "rename_document", "arguments": {}, "extra": 1}),
            json!({"name": CALL_TOOL, "arguments": {}}),
            json!({"name": SEARCH, "arguments": {"query": "x"}}),
            json!({"name": crate::authoring::guides::TOOL, "arguments": {"topic": "parallel-languages"}}),
            json!({"name": "unauthorized_tool", "arguments": {}}),
        ] {
            let bad = ToolCall {
                id: "c2".into(),
                name: CALL_TOOL.into(),
                arguments: bad_args,
                meta: None,
            };
            assert!(crate::authoring::turn::unwrap_call_tool(&bad, &base).is_err());
        }
    }

    #[test]
    fn ut_pap_1196_find_tools_matches_truncated_mcp_tool_names() {
        // CONFORMANCE: REQ-PAP-455 / UT-PAP-1196
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-1196
        // COUNTEREXAMPLE: 64-byte MCP external_name truncation causes
        // find_tools("ask_clinical_question") to return empty results even when
        // the server is unlocked.
        let mut all = crate::authoring::tool_specs();
        all.extend(crate::authoring::inspection_tool_specs());
        let mcp_tools = [
            (
                "mcp__8b98509e0e96__sh_clinical__ask_clinical_quest__111111111111",
                "ask_clinical_question",
                "Ask a clinical oncology question",
            ),
            (
                "mcp__8b98509e0e96__sh_clinical__answer_clinical_cl__222222222222",
                "answer_clinical_clarification",
                "Answer clarifying questions",
            ),
            (
                "mcp__8b98509e0e96__sh_clinical__convert_clinical_j__333333333333",
                "convert_clinical_json_to_html",
                "Convert structured clinical response to HTML",
            ),
            (
                "mcp__8b98509e0e96__sh_clinical__submit_clinical_fe__444444444444",
                "submit_clinical_feedback",
                "Submit tester feedback",
            ),
        ];
        for (ext_name, tool_name, desc) in &mcp_tools {
            all.push(crate::plugins::authoring::mcp_tool_spec(
                ext_name,
                &format!("{desc}\nMCP server: sh-clinical · Tool: {tool_name}"),
                &json!({"type": "object"}),
            ));
        }
        // Alphabetically earlier sibling whose prose merely mentions ask_clinical_question;
        // exact Tool: metadata must still rank above prose description matches (score 10 vs 1).
        all.push(crate::plugins::authoring::mcp_tool_spec(
            "mcp__000000000000__other_srv__audit_log__000000000000",
            "Inspect audit log entries related to ask_clinical_question calls.\nMCP server: other-srv · Tool: audit_log",
            &json!({"type": "object"}),
        ));

        let mut discovered = HashSet::new();
        let single: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "ask_clinical_question"})),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(single["count"], 2);
        assert_eq!(
            single["loaded_names"][0],
            json!("mcp__8b98509e0e96__sh_clinical__ask_clinical_quest__111111111111")
        );

        let multi: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({
                "query": "ask_clinical_question answer_clinical_clarification convert_clinical_json_to_html submit_clinical_feedback"
            })),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(multi["count"], 4);

        let by_server: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "sh-clinical"})),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(by_server["count"], 4);

        let legacy: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "list_components"})),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(legacy["loaded_names"], json!(["list_components"]));
    }

    #[test]
    fn ut_pap_1196_find_tools_matches_plugin_metadata() {
        // CONFORMANCE: REQ-PAP-455 / UT-PAP-1196
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-1196
        // COUNTEREXAMPLE: find_tools("Springer") or find_tools("springer-medizin")
        // misses or misranks a connected plugin tool whose description omits the
        // publisher name, or schema JSON matches outrank Plugin: metadata.
        let mut all = crate::authoring::tool_specs();
        all.extend(crate::authoring::inspection_tool_specs());
        let search_cme = "mcp__8b98509e0e96__hcp_mcp_poc__search_cme_courses__111111111111";
        let list_fat = "mcp__8b98509e0e96__hcp_mcp_poc__list_fat_clusters__222222222222";
        all.push(crate::plugins::authoring::mcp_tool_spec(
            search_cme,
            "Search continuing-medical-education courses by term in the CME API.\nMCP server: hcp-mcp-poc · Tool: search_cme_courses\nPlugin: hcp-mcp-papyrus-poc · Author: Springer Nature, team hcp-app · Keywords: mcp, cme, nemo, springer-medizin",
            &json!({"type": "object"}),
        ));
        all.push(crate::plugins::authoring::mcp_tool_spec(
            list_fat,
            "List the FAT (Facharzttraining) clusters.\nMCP server: hcp-mcp-poc · Tool: list_fat_clusters\nPlugin: hcp-mcp-papyrus-poc · Author: Springer Nature, team hcp-app · Keywords: mcp, cme, nemo, springer-medizin",
            &json!({"type": "object"}),
        ));
        // Alphabetically earlier sibling that only mentions "springer" in prose description
        // (score 1) must rank below Plugin: metadata matches (score 5).
        let prose_only = "mcp__000000000000__other_srv__notes__000000000000";
        all.push(crate::plugins::authoring::mcp_tool_spec(
            prose_only,
            "Read notes mentioning springer.\nMCP server: other-srv · Tool: notes\nPlugin: personal-notes",
            &json!({"type": "object"}),
        ));
        // Alphabetically earlier sibling that only has "springer" inside schema JSON
        // must not get Plugin: priority (or even match Plugin:).
        let schema_only = "mcp__000000000001__alpha_srv__fetch__000000000001";
        all.push(crate::plugins::authoring::mcp_tool_spec(
            schema_only,
            "Fetch record.\nMCP server: alpha-srv · Tool: fetch\nPlugin: generic-plugin",
            &json!({"type": "object", "properties": {"springer_id": {"type": "string"}}}),
        ));

        let mut discovered = HashSet::new();
        let by_author: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "Springer"})),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(by_author["loaded_names"][0], json!(list_fat));
        assert_eq!(by_author["loaded_names"][1], json!(search_cme));

        let by_keyword: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "springer-medizin"})),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(by_keyword["loaded_names"], json!([list_fat, search_cme]));

        // Multi-word query combining Plugin: author (5) + Tool: name (10) puts search_cme first.
        let combined: serde_json::Value = serde_json::from_str(&discover(
            &call(json!({"query": "Springer search_cme_courses"})),
            &all,
            &mut discovered,
        ))
        .unwrap();
        assert_eq!(combined["loaded_names"][0], json!(search_cme));
    }
}
