use super::*;
use crate::llm::{
    ChatRequest, LlmClient, LlmError, TokenStream, ToolCall, ToolChatResponse, ToolChatStep,
    ToolMessage, ToolSpec,
};
use std::sync::Mutex;

struct ContentFixture {
    writes: Mutex<usize>,
}
#[async_trait::async_trait]
impl turn::ConversationDomain for ContentFixture {
    fn check_live(&self) -> Result<(), LlmError> {
        Ok(())
    }
    fn is_write(&self, name: &str) -> bool {
        name == "edit_content"
    }
    fn handles(&self, name: &str) -> bool {
        name == "edit_content"
    }
    fn has_changes(&self) -> bool {
        *self.writes.lock().unwrap() > 0
    }
    async fn dispatch(&self, call: &ToolCall) -> Result<(String, bool), LlmError> {
        assert_eq!(
            call.name, "edit_content",
            "history/helpers must never enter the content adapter"
        );
        *self.writes.lock().unwrap() += 1;
        Ok(("atomic candidate updated".into(), true))
    }
}

struct FailedAfterTools {
    step: Mutex<usize>,
    helper: bool,
}
#[async_trait::async_trait]
impl LlmClient for FailedAfterTools {
    fn name(&self) -> String {
        "conformance fixture".into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        _: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let mut step = self.step.lock().unwrap();
        let last = match messages.last().unwrap() {
            ToolMessage::ToolResult { content, .. } => content,
            _ => panic!("missing correlated tool result"),
        };
        if *step == 0 {
            assert!(last.contains("Earlier exact instruction"));
            *step += 1;
            return Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
                call("edit_content"),
            ])));
        }
        if self.helper {
            assert!(last.contains("do not write the live document"));
        } else {
            assert_eq!(last, "atomic candidate updated");
        }
        Err(LlmError::Unavailable("provider connection lost".into()))
    }
}

fn call(name: &str) -> ToolCall {
    ToolCall {
        id: format!("call-{name}"),
        name: name.into(),
        arguments: json!({}),
        meta: None,
    }
}

#[tokio::test]
async fn ut_pap_574_content_uses_common_history_failure_policy_and_helper_write_gate() {
    // CONFORMANCE: REQ-PAP-352 / IT-PAP-266
    // CONFORMANCE: REQ-PAP-314 / UT-PAP-574
    // CONFORMANCE: REQ-PAP-324 / UT-PAP-584
    // COUNTEREXAMPLE: tiny legacy counters pause the loop, or a style domain consumes history tools, loses a
    // complete candidate after provider failure, or permits helper writes.
    for helper in [false, true] {
        let client = FailedAfterTools {
            step: Mutex::new(0),
            helper,
        };
        let content = ContentFixture {
            writes: Mutex::new(0),
        };
        let history = vec![ChatTurn::now("user", "Earlier exact instruction")];
        let mut specs = tool_specs()
            .into_iter()
            .filter(|tool| tool.name == "read_chat_history")
            .collect::<Vec<_>>();
        specs.push(ToolSpec {
            name: "edit_content".into(),
            description: "Edit candidate content".into(),
            parameters: json!({"type":"object","properties":{}}),
        });
        if helper {
            specs.extend(
                helper_tool_specs()
                    .into_iter()
                    .filter(|tool| tool.name == "submit_report"),
            );
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = turn::run_conversation_tool_loop(
            &client,
            vec![],
            &specs,
            String::new(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call("read_chat_history")])),
            &tx,
            crate::config::ToolLoopConfig {
                max_iterations: 1,
                max_identical_calls: 0,
                max_stale_reads: 0,
                max_no_progress_writes: 0,
                max_request_chars: 0,
            },
            false,
            &history,
            &[],
            &PluginAuthoringSnapshot::empty(),
            None,
            false,
            None,
            None,
            None,
            None,
            None,
            true,
            None,
            Some(&content),
            None,
            None,
        )
        .await;
        if helper {
            assert!(result.is_err());
            assert_eq!(*content.writes.lock().unwrap(), 0);
        } else {
            let outcome = result.unwrap();
            assert!(outcome.interrupted);
            assert!(outcome.failed.is_none());
            assert!(outcome.write_attempted);
            assert_eq!(*content.writes.lock().unwrap(), 1);
            assert_eq!(outcome.body, "");
            assert!(outcome.design.is_none());
        }
        let mut names = Vec::new();
        let mut interrupted = false;
        while let Ok(event) = rx.try_recv() {
            if event["type"] == "tool" {
                names.push(event["name"].as_str().unwrap().to_owned());
            }
            if event["type"] == "loop_interrupted" {
                interrupted = true;
                assert_eq!(event["changed"], true);
            }
            assert_ne!(event["type"], "canvas");
        }
        assert_eq!(names, vec!["read_chat_history", "edit_content"]);
        assert_eq!(interrupted, !helper);
    }
}

struct LibraryReaderClient {
    step: Mutex<usize>,
}
#[async_trait::async_trait]
impl LlmClient for LibraryReaderClient {
    fn name(&self) -> String {
        "openai/library-integration-fixture".into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        specs: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        assert!(specs.iter().any(|s| s.name == "search_library"));
        assert!(specs.iter().any(|s| s.name == "read_library_context"));
        let ToolMessage::ToolResult { name, content, .. } = messages.last().unwrap() else {
            panic!("missing library tool result")
        };
        let result: serde_json::Value = serde_json::from_str(content).unwrap();
        let mut step = self.step.lock().unwrap();
        if *step == 0 {
            assert_eq!(name, "search_library");
            assert_eq!(result["scope"], "active");
            assert_eq!(result["results"][0]["title"], "Loop library source");
            *step += 1;
            let mut read = call("read_library_context");
            read.arguments = json!({"hit_ref":result["results"][0]["hit_ref"]});
            Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
                read,
            ])))
        } else {
            assert_eq!(name, "read_library_context");
            assert_eq!(result["text"], "Library-only sentence 838.");
            assert_eq!(result["title"], "Loop library source");
            *step += 1;
            Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                "Found the library sentence.".into(),
            )))
        }
    }
}

#[tokio::test]
async fn it_pap_244_document_content_and_helper_loops_share_library_dispatch() {
    // CONFORMANCE: REQ-PAP-335 / IT-PAP-244
    // COUNTEREXAMPLE: a style adapter swallows library reads, helper read-only admission refuses them, or library retrieval writes content.
    let root = tempfile::tempdir().unwrap();
    let registry = std::sync::Arc::new(
        crate::identities::IdentityRegistry::start(
            root.path(),
            crate::identities::Transport::Disabled,
        )
        .await
        .unwrap(),
    );
    let owner = registry.current();
    let source = owner
        .store
        .create("Loop library source", "plain", "")
        .unwrap();
    owner
        .store
        .update(
            &source.id,
            None,
            Some("<p>Library-only sentence 838.</p>"),
            "",
            None,
        )
        .unwrap();
    let original = owner.store.read(&source.id).unwrap().body_html;
    for mode in ["document", "style", "helper"] {
        let library = model_tools::library::LibraryTurn::new(registry.clone(), owner.clone());
        let client = LibraryReaderClient {
            step: Mutex::new(0),
        };
        let adapter = ContentFixture {
            writes: Mutex::new(0),
        };
        let mut specs = library.specs();
        if mode == "helper" {
            specs.extend(
                helper_tool_specs()
                    .into_iter()
                    .filter(|s| s.name == "submit_report"),
            );
        }
        let mut search = call("search_library");
        search.arguments = json!({"query":"Loop library source"});
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let outcome = turn::run_conversation_tool_loop(
            &client,
            vec![],
            &specs,
            "<p>Current document.</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![search])),
            &tx,
            crate::config::ToolLoopConfig {
                max_iterations: 1,
                max_identical_calls: 0,
                max_stale_reads: 0,
                max_no_progress_writes: 0,
                max_request_chars: 0,
            },
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::empty(),
            None,
            false,
            None,
            None,
            None,
            None,
            None,
            false,
            None,
            if mode == "document" {
                None
            } else {
                Some(&adapter)
            },
            Some(&library),
            None,
        )
        .await
        .unwrap();
        assert_eq!(*client.step.lock().unwrap(), 2, "{mode}");
        assert_eq!(*adapter.writes.lock().unwrap(), 0, "{mode}");
        assert!(!outcome.write_attempted, "{mode}");
        assert_eq!(owner.store.read(&source.id).unwrap().body_html, original);
    }
}

struct DiscoveryReader {
    reads: Mutex<usize>,
}
#[async_trait::async_trait]
impl turn::ConversationDomain for DiscoveryReader {
    fn check_live(&self) -> Result<(), LlmError> {
        Ok(())
    }
    fn is_write(&self, _: &str) -> bool {
        false
    }
    fn handles(&self, name: &str) -> bool {
        name == "mcp__records__lookup_record"
    }
    fn has_changes(&self) -> bool {
        false
    }
    async fn dispatch(&self, call: &ToolCall) -> Result<(String, bool), LlmError> {
        assert_eq!(call.name, "mcp__records__lookup_record");
        assert_eq!(call.arguments, json!({"id":"actual-id"}));
        *self.reads.lock().unwrap() += 1;
        Ok(("actual record count: 1".into(), false))
    }
}
struct DiscoveryClient {
    expected_local: bool,
    expected_progressive: bool,
    step: Mutex<usize>,
    model: &'static str,
    helper: bool,
    expected: ToolSpec,
}
#[async_trait::async_trait]
impl LlmClient for DiscoveryClient {
    fn name(&self) -> String {
        self.model.into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        specs: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        // CONFORMANCE: REQ-PAP-344 / IT-PAP-253
        // COUNTEREXAMPLE: a local document/helper continuation loses guidance or hosted conversations receive injected local policy.
        let policies = messages
            .iter()
            .filter(|m| matches!(m, ToolMessage::System(s) if s.contains("Infer the user intent")))
            .count();
        assert_eq!(policies, usize::from(self.expected_local));
        let ToolMessage::ToolResult { name, content, .. } = messages.last().unwrap() else {
            panic!("no tool result")
        };
        if self.helper {
            assert!(specs.iter().any(|s| s.name == "submit_report"));
        }
        if !self.expected_progressive {
            // OpenAI receives full opening directly without call_tool.
            assert_eq!(name, "mcp__records__lookup_record");
            assert_eq!(content, "actual record count: 1");
            assert!(specs
                .iter()
                .any(|s| s.name == "mcp__records__lookup_record"));
            return Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                "one actual record".into(),
            )));
        }
        let mut step = self.step.lock().unwrap();
        let args = match *step {
            0 => {
                assert_eq!(name, "mcp__records__lookup_record");
                assert!(content.contains("not currently advertised"));
                json!({"query":null})
            }
            1 => {
                assert_eq!(name, "find_tools");
                assert!(content.starts_with("error:"));
                assert!(!specs
                    .iter()
                    .any(|s| s.name == "mcp__records__lookup_record"));
                json!({"query":"no-match"})
            }
            2 => {
                let result: serde_json::Value = serde_json::from_str(content).unwrap();
                assert_eq!(result["loaded_names"], json!([]));
                assert_eq!(result["count"], 0);
                json!({"query":"lookup_record"})
            }
            3 => {
                let result: serde_json::Value = serde_json::from_str(content).unwrap();
                assert_eq!(
                    result["loaded_names"],
                    json!(["mcp__records__lookup_record"])
                );
                assert_eq!(result["count"], 1);
                // Opening/active tool array remains immutable (KV cache preserved),
                // while loaded_tools delivers the complete schema inside the tool result.
                assert!(!specs
                    .iter()
                    .any(|s| s.name == "mcp__records__lookup_record"));
                assert!(specs.iter().any(|s| s.name == "call_tool"));
                let loaded = &result["loaded_tools"].as_array().unwrap()[0];
                assert_eq!(loaded["name"], self.expected.name);
                assert_eq!(loaded["description"], self.expected.description);
                assert_eq!(loaded["parameters"], self.expected.parameters);
                *step += 1;
                let mut invoke = call("call_tool");
                invoke.arguments = json!({
                    "name": "mcp__records__lookup_record",
                    "arguments": {"id": "actual-id"}
                });
                return Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
                    invoke,
                ])));
            }
            4 => {
                assert_eq!(name, "call_tool");
                assert_eq!(content, "actual record count: 1");
                return Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                    "one actual record".into(),
                )));
            }
            _ => panic!("unexpected step"),
        };
        *step += 1;
        let mut search = call("find_tools");
        search.arguments = args;
        Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
            search,
        ])))
    }
}
#[tokio::test]
async fn it_pap_253_local_discovery() {
    // CONFORMANCE: REQ-PAP-344 / IT-PAP-253
    // COUNTEREXAMPLE: an unadvertised call reaches content, discovery writes,
    // correction fails to load the exact schema, or hosted tools are deferred.
    // CONFORMANCE: REQ-PAP-344 / IT-PAP-253
    // COUNTEREXAMPLE: Prism bypasses deferred discovery or expected authority follows the faulty classifier.
    for (model, expected_local, expected_progressive) in [
        ("llamacpp/qwen", true, true),
        ("mistralrs/gemma", true, true),
        ("prism/bonsai", true, true),
        ("xai/grok", false, true),
        ("openai/gpt-6", false, false),
    ] {
        assert_eq!(local_tools::is_local(model), expected_local);
        assert_eq!(
            local_tools::uses_progressive_catalogue(model),
            expected_progressive
        );
        for helper in [false, true] {
            let reader = DiscoveryReader {
                reads: Mutex::new(0),
            };
            let expected = ToolSpec {
                name: "mcp__records__lookup_record".into(),
                description: "Read the actual record".into(),
                parameters: json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}),
            };
            let client = DiscoveryClient {
                expected_local,
                expected_progressive,
                step: Mutex::new(0),
                model,
                helper,
                expected: expected.clone(),
            };
            let mut specs = vec![expected];
            if helper {
                specs.extend(
                    helper_tool_specs()
                        .into_iter()
                        .filter(|s| s.name == "submit_report"),
                );
            }
            let opening = local_tools::opening(model, &specs);
            assert_eq!(
                opening
                    .iter()
                    .any(|s| s.name == "mcp__records__lookup_record"),
                !expected_progressive
            );
            let mut read = call("mcp__records__lookup_record");
            read.arguments = json!({"id":"actual-id"});
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let original = "<p>Unchanged original.</p>";
            let outcome = turn::run_conversation_tool_loop(
                &client,
                vec![],
                &specs,
                original.into(),
                ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![read])),
                &tx,
                crate::config::ToolLoopConfig {
                    max_iterations: 1,
                    max_identical_calls: 0,
                    max_stale_reads: 0,
                    max_no_progress_writes: 0,
                    max_request_chars: 0,
                },
                false,
                &[],
                &[],
                &PluginAuthoringSnapshot::empty(),
                None,
                false,
                None,
                None,
                None,
                None,
                None,
                true,
                None,
                Some(&reader),
                None,
                None,
            )
            .await
            .unwrap();
            assert_eq!(outcome.body, original);
            assert!(!outcome.write_attempted);
            assert!(!outcome.interrupted);
            assert!(outcome.failed.is_none());
            assert_eq!(outcome.reply, "one actual record");
            assert_eq!(*reader.reads.lock().unwrap(), 1);
        }
    }
}

/// IT-PAP-357: a scripted model that reads a long document the fast way —
/// overview, find, read — and records the tools each request offered.
struct ReadingClient {
    model: &'static str,
    step: Mutex<usize>,
    offered: Mutex<Vec<Vec<String>>>,
    empty: bool,
}
#[async_trait::async_trait]
impl LlmClient for ReadingClient {
    fn name(&self) -> String {
        self.model.into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        specs: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.offered
            .lock()
            .unwrap()
            .push(specs.iter().map(|s| s.name.clone()).collect());
        if self.empty {
            return Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                String::new(),
            )));
        }
        let ToolMessage::ToolResult { name, content, .. } = messages.last().unwrap() else {
            panic!("no tool result")
        };
        let mut step = self.step.lock().unwrap();
        *step += 1;
        let next = match *step {
            1 => {
                assert_eq!(name, "get_outline");
                assert!(
                    content.starts_with("Overview of a long document: "),
                    "{content}"
                );
                assert!(content.len() <= crate::tools::OVERVIEW_BUDGET);
                let after = content
                    .rsplit("after=\"")
                    .next()
                    .and_then(|rest| rest.split('"').next())
                    .unwrap()
                    .to_string();
                ("get_outline", json!({ "after": after }))
            }
            2 => {
                assert_eq!(name, "get_outline");
                let listing = content.split("\n… ").next().unwrap();
                if crate::authoring::local_tools::is_local(self.model) {
                    assert!(
                        listing.len() <= crate::tools::LOCAL_PAGE_BUDGET,
                        "{} bytes",
                        listing.len()
                    );
                } else {
                    assert!(listing.len() > crate::tools::LOCAL_PAGE_BUDGET);
                }
                assert!(content.contains("for the next part."), "{content}");
                ("find_in_document", json!({ "query": "missing invoices" }))
            }
            3 => {
                assert_eq!(name, "find_in_document");
                assert!(content.starts_with("1 elements match"), "{content}");
                let id = content.lines().nth(1).unwrap().split(' ').next().unwrap();
                ("read_element", json!({ "id": id }))
            }
            4 => {
                assert_eq!(name, "read_element");
                assert!(
                    content.contains("The audit found 17 missing invoices."),
                    "{content}"
                );
                return Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                    "17".into(),
                )));
            }
            other => panic!("unexpected step {other}"),
        };
        Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
            ToolCall {
                id: format!("c{}", *step),
                name: next.0.into(),
                arguments: next.1,
                meta: None,
            },
        ])))
    }
}

#[tokio::test]
async fn it_pap_357_overview_find_and_empty_answer() {
    // CONFORMANCE: REQ-PAP-414 / IT-PAP-357
    // COUNTEREXAMPLE: a long document is listed whole, a local model reads
    // 64 KiB outline parts, a local model has to
    // discover a text search (changing its tool list mid-turn), or a question
    // ends with an empty reply.
    let mut body = String::from("<h1>Quarterly operations record</h1>");
    for index in 0..2700 {
        if index == 2650 {
            body.push_str("<p>The audit found 17 missing invoices.</p>");
        }
        body.push_str(&format!("<p>Entry {index} on budget and growth.</p>"));
    }
    let specs = tool_specs();
    for model in ["llamacpp/ggml-org/Inkling-2-Mini-GGUF", "anthropic/claude"] {
        assert!(
            local_tools::opening(model, &specs)
                .iter()
                .any(|s| s.name == "find_in_document"),
            "{model} opening offers find_in_document"
        );
        let client = ReadingClient {
            model,
            step: Mutex::new(0),
            offered: Mutex::new(Vec::new()),
            empty: false,
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = run_tool_loop(
            &client,
            vec![ToolMessage::User(
                "How many invoices did the audit find missing?".into(),
            )],
            &specs,
            body.clone(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call("get_outline")])),
            &tx,
            crate::config::ToolLoopConfig {
                max_iterations: 60,
                max_identical_calls: 3,
                max_stale_reads: 6,
                max_no_progress_writes: 3,
                max_request_chars: 0,
            },
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::empty(),
        )
        .await
        .unwrap();
        assert_eq!(outcome.reply, "17", "{model}");
        assert_eq!(tools::strip(&outcome.body), body);
        assert!(!outcome.write_attempted);
        let offered = client.offered.lock().unwrap().clone();
        assert_eq!(offered.len(), 4, "{model}");
        assert!(
            offered.iter().all(|tools| tools == &offered[0]),
            "{model}: the tool list never changes during the turn"
        );
        assert!(offered[0].iter().any(|name| name == "find_in_document"));
    }

    let client = ReadingClient {
        model: "llamacpp/ggml-org/Inkling-2-Mini-GGUF",
        step: Mutex::new(0),
        offered: Mutex::new(Vec::new()),
        empty: true,
    };
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let outcome = run_tool_loop(
        &client,
        vec![ToolMessage::User("What is this document about?".into())],
        &specs,
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call("get_outline")])),
        &tx,
        crate::config::ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 3,
            max_stale_reads: 6,
            max_no_progress_writes: 3,
            max_request_chars: 0,
        },
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::empty(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.reply, turn::EMPTY_ANSWER_REPLY);
    assert_eq!(
        client.offered.lock().unwrap().len(),
        2,
        "one extra request only"
    );
}

struct ProgressiveLoopClient {
    step: Mutex<usize>,
    offered: Mutex<Vec<Vec<String>>>,
}
#[async_trait::async_trait]
impl LlmClient for ProgressiveLoopClient {
    fn name(&self) -> String {
        "llamacpp/gemma-4-31b".into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        specs: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.offered
            .lock()
            .unwrap()
            .push(specs.iter().map(|s| s.name.clone()).collect());
        let mut step = self.step.lock().unwrap();
        *step += 1;
        let last = messages.last().unwrap();
        match *step {
            1 => {
                let ToolMessage::ToolResult { name, content, .. } = last else {
                    panic!()
                };
                assert_eq!(name, "find_tools");
                assert!(content.contains("rename_document") && content.contains("inspect_style"));
                let mut c = call("call_tool");
                c.arguments =
                    json!({"name": "rename_document", "arguments": {"title": "Bilingual Brief"}});
                Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![c])))
            }
            2 => {
                let ToolMessage::ToolResult { name, content, .. } = last else {
                    panic!()
                };
                assert_eq!(name, "call_tool");
                assert!(content.starts_with("ok:"), "{content}");
                let mut c = call("replace_document");
                c.arguments = json!({"html": "<section lang='de' data-papyrus-parallel='bad'><p>Hallo</p></section><section lang='fr'><p>Bonjour</p></section>"});
                Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![c])))
            }
            3 => Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                "Attempted finish with container parallel attr.".into(),
            ))),
            4 => {
                let ToolMessage::User(msg) = last else {
                    panic!("expected correction prompt, got {last:?}")
                };
                assert!(msg.contains("read_guide(\"parallel-languages\")"), "{msg}");
                let mut c = call("read_guide");
                c.arguments = json!({"topic": "parallel-languages"});
                Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![c])))
            }
            5 => {
                let ToolMessage::ToolResult { name, content, .. } = last else {
                    panic!()
                };
                assert_eq!(name, "read_guide");
                assert!(content.contains("data-papyrus-parallel"));
                let mut c = call("replace_document");
                c.arguments = json!({"html": "<section lang=\"de\"><p data-papyrus-parallel=\"greeting\">Hallo</p></section><section lang=\"fr\"><p data-papyrus-parallel=\"greeting\">Bonjour</p></section>"});
                Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![c])))
            }
            6 => Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                "Renamed and linked both languages cleanly.".into(),
            ))),
            other => panic!("unexpected step {other}"),
        }
    }
}

#[tokio::test]
async fn it_pap_406_cache_safe_progressive_disclosure_loop() {
    // CONFORMANCE: REQ-PAP-455 / IT-PAP-406
    // COUNTEREXAMPLE: find_tools mutates the active tool array mid-turn, call_tool
    // leaks inner tool names onto ToolResult, helper turns bypass helper_role_refusal,
    // or container data-papyrus-parallel commits without deterministic correction.
    let mut find = call("find_tools");
    find.arguments = json!({"query": "rename style"});
    let client = ProgressiveLoopClient {
        step: Mutex::new(0),
        offered: Mutex::new(Vec::new()),
    };
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let specs = tool_specs();
    let catalog =
        crate::designs::DesignCatalog::load_shipment(std::path::Path::new("designs")).unwrap();
    let outcome = turn::run_conversation_tool_loop(
        &client,
        vec![],
        &specs,
        "<p>Initial</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![find])),
        &tx,
        crate::config::ToolLoopConfig {
            max_iterations: 16,
            max_identical_calls: 4,
            max_stale_reads: 6,
            max_no_progress_writes: 4,
            max_request_chars: 0,
        },
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::empty(),
        None,
        false,
        None,
        None,
        None,
        Some((&catalog, "plain", "Draft")),
        None,
        true,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(outcome.title.as_deref(), Some("Bilingual Brief"));
    assert_eq!(outcome.reply, "Renamed and linked both languages cleanly.");
    assert!(outcome.body.contains("data-papyrus-parallel=\"greeting\""));
    {
        let offered = client.offered.lock().unwrap();
        assert_eq!(offered.len(), 6);
        assert!(
            offered.iter().all(|tools| tools == &offered[0]),
            "active tool list mutated!"
        );
    }

    // Helper turn: call_tool dispatching a write tool must be blocked by helper_role_refusal.
    struct HelperRejectClient;
    #[async_trait::async_trait]
    impl LlmClient for HelperRejectClient {
        fn name(&self) -> String {
            "llamacpp/gemma-4-31b".into()
        }
        async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
            unreachable!()
        }
        async fn chat_tools(
            &self,
            messages: Vec<ToolMessage>,
            _: &[ToolSpec],
        ) -> Result<ToolChatStep, LlmError> {
            let ToolMessage::ToolResult { name, content, .. } = messages.last().unwrap() else {
                panic!()
            };
            assert_eq!(name, "call_tool");
            assert!(
                content.contains("parallel helpers gather and prepare information"),
                "{content}"
            );
            Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                "blocked cleanly".into(),
            )))
        }
    }
    let mut helper_specs = helper_tool_specs();
    helper_specs.extend(
        tool_specs()
            .into_iter()
            .filter(|s| s.name == "append_document"),
    );
    let mut write_via_wrapper = call("call_tool");
    write_via_wrapper.arguments =
        json!({"name": "append_document", "arguments": {"html": "<p>illegal</p>"}});
    let helper_outcome = run_tool_loop(
        &HelperRejectClient,
        vec![ToolMessage::User("Gather facts".into())],
        &helper_specs,
        "<p>Doc</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![write_via_wrapper])),
        &tx,
        crate::config::ToolLoopConfig {
            max_iterations: 4,
            max_identical_calls: 2,
            max_stale_reads: 2,
            max_no_progress_writes: 2,
            max_request_chars: 0,
        },
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::empty(),
    )
    .await
    .unwrap();
    assert_eq!(helper_outcome.reply, "blocked cleanly");
    assert!(!helper_outcome.write_attempted);
}
