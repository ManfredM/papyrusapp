//! UT-PAP-1102…1105 / IT-PAP-367 / IT-PAP-370…372 / IT-PAP-376 (issue #1756): offering `run_script`, the
//! bridge's gates, and a script's round trip through the real helper and the
//! tool loop.

use std::sync::Mutex;

use serde_json::{json, Map, Value};

use super::call_path;
use super::script_bridge::ScriptBridge;
use super::turn::ConversationDomain;
use super::*;
use crate::llm::{
    ChatRequest, LlmClient, LlmError, TokenStream, ToolCall, ToolChatResponse, ToolChatStep,
    ToolMessage, ToolSpec,
};
use crate::script_tool;

const BODY: &str = "<h1>Ledger</h1><p>Invoice 1 paid.</p><p>Invoice 2 open.</p><p>Receipt 3.</p><p>Invoice 4 open.</p>";

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// Refuses every call whose arguments name `"blocked"`.
struct Gatekeeper;

#[async_trait::async_trait]
impl ConversationDomain for Gatekeeper {
    fn check_live(&self) -> Result<(), LlmError> {
        Ok(())
    }
    fn authorize_call(&self, call: &ToolCall, _annotated: &str) -> Result<(), String> {
        if call.arguments.get("query").and_then(Value::as_str) == Some("blocked") {
            return Err("this content cannot be searched".into());
        }
        Ok(())
    }
    fn is_write(&self, _: &str) -> bool {
        false
    }
    fn handles(&self, _: &str) -> bool {
        false
    }
    fn has_changes(&self) -> bool {
        false
    }
    async fn dispatch(&self, _: &ToolCall) -> Result<(String, bool), LlmError> {
        unreachable!()
    }
}

#[tokio::test]
async fn ut_pap_1102_offer_and_call_gates() {
    // CONFORMANCE: REQ-PAP-430 / UT-PAP-1102
    // COUNTEREXAMPLE: run_script offered without the opt-in, a script that can
    // call a writing tool, or a call that skips the domain's admission or
    // reaches dispatch without showing progress.
    let all = tool_specs();
    script_tool::use_built_helper();

    // Offered only when enabled, with the helper present and a callable tool.
    let none_callable: Vec<ToolSpec> = all
        .iter()
        .filter(|spec| {
            !script_tool::SCRIPT_CALLABLE.contains(&spec.name.as_str())
                && !script_tool::SCRIPT_EDITS.contains(&spec.name.as_str())
        })
        .cloned()
        .collect();
    let offered = {
        let _opt_in = script_tool::OPT_IN_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::env::remove_var(script_tool::OPT_IN_ENV);
        let unset = script_tool::offered_spec(&all, "test/any-model");
        std::env::set_var(script_tool::OPT_IN_ENV, "1");
        let without_callable = script_tool::offered_spec(&none_callable, "test/any-model");
        let offered = script_tool::offered_spec(&all, "test/any-model");
        std::env::remove_var(script_tool::OPT_IN_ENV);
        assert!(unset.is_none());
        assert!(without_callable.is_none());
        offered.expect("offered with the override on and the helper present")
    };
    assert_eq!(offered.name, "run_script");
    assert_eq!(
        offered.parameters,
        json!({"type": "object", "properties": {"script": {"type": "string", "description": "the Python source to run"}}, "required": ["script"], "additionalProperties": false})
    );
    assert!(offered.description.contains(
        "get_outline(after=None, source_id=None, version=None), read_element(id, offset=None, source_id=None, version=None), find_in_document(query, limit=None, version=None)"
    ));
    assert!(offered
        .description
        .contains("pandas, numpy and other packages do not exist"));

    // Handed: advertised callable tools in SCRIPT_CALLABLE order.
    let some: Vec<ToolSpec> = all
        .iter()
        .filter(|spec| {
            matches!(
                spec.name.as_str(),
                "find_in_document" | "get_outline" | "replace_document"
            )
        })
        .cloned()
        .collect();
    assert_eq!(
        script_tool::handed_functions(&some),
        vec!["get_outline".to_string(), "find_in_document".to_string()]
    );
    let described = script_tool::tool_spec(&some);
    assert!(described.description.contains(
        "get_outline(after=None, source_id=None, version=None), find_in_document(query, limit=None, version=None). "
    ));
    assert!(!described.description.contains("read_element("));

    // The gates, in order, against a working copy.
    let initial = tools::annotate(BODY);
    let mut working = initial.clone();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let plugins = PluginAuthoringSnapshot::empty();
    let gatekeeper = Gatekeeper;
    let mut bridge = ScriptBridge {
        specs: &some,
        advertised: &some,
        local: false,
        domain: Some(&gatekeeper),
        working: &mut working,
        initial_body: &initial,
        strict: false,
        history: &[],
        components: &[],
        plugins: &plugins,
        events: &events,
        read_tools: true,
        privacy_shield_active: false,
        sources: None,
        library: None,
        calls: 0,
        write_attempted: false,
        edits: 0,
        nested_log: Vec::new(),
        tool_observations: Vec::new(),
    };
    assert_eq!(
        bridge
            .answer("replace_document", args(json!({"html": "<p>x</p>"})))
            .await,
        Err("replace_document is not available inside scripts".into())
    );
    assert_eq!(
        bridge
            .answer("read_element", args(json!({"id": "p1"})))
            .await,
        Err("read_element is not offered in this conversation".into())
    );
    assert_eq!(
        bridge
            .answer(
                "find_in_document",
                args(json!({"query": "open", "limit": 50}))
            )
            .await,
        Err(
            "tool 'find_in_document' arguments failed local validation: ".to_string()
                + &crate::llm::validate_tool_arguments(
                    some.iter()
                        .find(|spec| spec.name == "find_in_document")
                        .unwrap(),
                    &json!({"query": "open", "limit": 50}),
                )
                .unwrap_err()
        )
    );
    assert_eq!(
        bridge
            .answer("find_in_document", args(json!({"query": "blocked"})))
            .await,
        Err("this content cannot be searched".into())
    );
    assert!(
        received.try_recv().is_err(),
        "a refused call shows no progress"
    );

    let call = ToolCall {
        id: "direct".into(),
        name: "find_in_document".into(),
        arguments: json!({"query": "open"}),
        meta: None,
    };
    let direct = dispatch_with_images(&call, &initial, &initial, &[], false, &[], &[], &plugins);
    assert!(
        direct.result_text.starts_with("2 elements match"),
        "{}",
        direct.result_text
    );
    assert_eq!(
        bridge
            .answer("find_in_document", args(json!({"query": "open"})))
            .await,
        Ok(direct.result_text)
    );
    assert_eq!(
        received.try_recv().unwrap(),
        json!({"type": "tool", "name": "find_in_document"})
    );

    // A referenced document goes through the shared source read, refused
    // like a direct call when the turn has no attached-source store.
    assert_eq!(
        bridge
            .answer("get_outline", args(json!({"source_id": "doc-2"})))
            .await,
        Err("local folder access is unavailable in this context".into())
    );
    assert_eq!(
        received.try_recv().unwrap(),
        json!({"type": "tool", "name": "get_outline"})
    );

    // A tool error reaches the script without its prefix.
    let error = bridge
        .answer("find_in_document", args(json!({"query": ""})))
        .await
        .unwrap_err();
    assert!(!error.starts_with("error:") && !error.is_empty(), "{error}");
    assert_eq!(
        received.try_recv().unwrap(),
        json!({"type": "tool", "name": "find_in_document"})
    );
    assert!(received.try_recv().is_err());
    assert_eq!(bridge.calls, 5);
}

/// A model that answers with one script, then reports what came back.
struct ScriptingClient {
    script: &'static str,
    seen: Mutex<Vec<ToolMessage>>,
}

#[async_trait::async_trait]
impl LlmClient for ScriptingClient {
    fn name(&self) -> String {
        "anthropic/claude".into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        _: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let last = messages.last().unwrap().clone();
        self.seen.lock().unwrap().push(last);
        Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
            "3".into(),
        )))
    }
}

#[tokio::test]
async fn it_pap_367_script_round_trip_through_the_loop() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-367
    // COUNTEREXAMPLE: the script's intermediate results reach the model, its
    // calls show no progress, the helper is left running, or the document
    // changes.
    script_tool::use_built_helper();
    let mut specs = tool_specs();
    specs.push(script_tool::tool_spec(&specs));
    let script = r#"
found = find_in_document(query="invoice", limit=20)
ids = [line.split(" ")[0] for line in found.splitlines()[1:]]
open_ones = [i for i in ids if "open" in read_element(id=i)]
{"count": len(ids), "open": len(open_ones)}
"#;
    let client = ScriptingClient {
        script,
        seen: Mutex::new(Vec::new()),
    };
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let outcome = run_tool_loop(
        &client,
        vec![ToolMessage::User("How many invoices are open?".into())],
        &specs,
        BODY.to_string(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "s1".into(),
            name: "run_script".into(),
            arguments: json!({ "script": client.script }),
            meta: None,
        }])),
        &events,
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
    assert_eq!(outcome.reply, "3");
    assert_eq!(tools::strip(&outcome.body), BODY);
    assert!(!outcome.write_attempted);

    let seen = client.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let ToolMessage::ToolResult { name, content, .. } = &seen[0] else {
        panic!("not a tool result: {:?}", seen[0])
    };
    assert_eq!(name, "run_script");
    assert_eq!(
        serde_json::from_str::<Value>(content).unwrap(),
        json!({"result": {"count": 3, "open": 2}}),
        "{content}"
    );
    assert!(
        !content.contains("elements match"),
        "intermediate results stay out"
    );

    let mut tools_shown = Vec::new();
    while let Ok(event) = received.try_recv() {
        if event["type"] == "tool" {
            tools_shown.push(event["name"].as_str().unwrap().to_string());
        }
    }
    assert_eq!(
        tools_shown,
        vec![
            "run_script",
            "find_in_document",
            "read_element",
            "read_element",
            "read_element"
        ]
    );
}

/// A Library holding one document, for the Library reading tools.
async fn library_with_ledger(
    root: &std::path::Path,
) -> (
    std::sync::Arc<crate::identities::IdentityRegistry>,
    super::model_tools::library::LibraryTurn,
) {
    let registry = std::sync::Arc::new(
        crate::identities::IdentityRegistry::start(root, crate::identities::Transport::Disabled)
            .await
            .unwrap(),
    );
    let owner = registry.current();
    let document = owner.store.create("Quarterly ledger", "plain", "").unwrap();
    owner
        .store
        .update(
            &document.id,
            None,
            Some("<p>The quarterly ledger is kept at the harbour office.</p>"),
            "",
            None,
        )
        .unwrap();
    let turn = super::model_tools::library::LibraryTurn::new(registry.clone(), owner);
    (registry, turn)
}

#[tokio::test]
async fn ut_pap_1103_shared_read_path_and_signatures() {
    // CONFORMANCE: REQ-PAP-430 / UT-PAP-1103
    // COUNTEREXAMPLE: a script reads files without the read capability, or is
    // handed a signature typed by hand that drifts from the tool's schema.
    let root = tempfile::tempdir().unwrap();
    let (_registry, library) = library_with_ledger(root.path()).await;
    let mut specs = tool_specs();
    specs.extend(library.specs());
    let editing = script_tool::SCRIPT_EDITS
        .iter()
        .filter(|name| specs.iter().any(|spec| spec.name == **name))
        .map(|name| name.to_string());
    assert_eq!(
        script_tool::handed_functions(&specs),
        script_tool::SCRIPT_CALLABLE
            .map(String::from)
            .into_iter()
            .chain(editing)
            .collect::<Vec<_>>()
    );
    let described = script_tool::tool_spec(&specs).description;
    for signature in [
        "file_read(source_id, path, range_mode, offset, count)",
        "line_count(source_id, path)",
        "list_directory(source_id, path=None)",
        "search_library(query, include_archived=None, limit=None, scope=None)",
        "read_library_context(hit_ref, count=None, offset=None)",
    ] {
        assert!(described.contains(signature), "{signature} in {described}");
    }
    // IT-PAP-377: the description steers large-file totals to the reliable
    // pattern; a turn that cannot read files is told none of it.
    for guidance in [
        r#"file_read(range_mode="lines"), starting at offset=1 and continuing at each result's next_start_line until eof is true"#,
        "Parse each page's content with the csv module",
        "update running totals on every page instead of collecting the rows",
        "decimal.Decimal or as integer cents, never as floats",
    ] {
        assert!(described.contains(guidance), "{guidance} in {described}");
    }
    let without_files: Vec<ToolSpec> = specs
        .iter()
        .filter(|spec| spec.name != "file_read")
        .cloned()
        .collect();
    assert!(!script_tool::tool_spec(&without_files)
        .description
        .contains("next_start_line"));
    // CONFORMANCE: REQ-PAP-430 / UT-PAP-1103
    assert!(
        described.contains("PDFs") && described.contains("upload_file"),
        "run_script must warn that PDFs/binary files use upload_file: {described}"
    );
    let without_source_readers: Vec<ToolSpec> = specs
        .iter()
        .filter(|spec| {
            !matches!(
                spec.name.as_str(),
                "file_read" | "line_count" | "search_files"
            )
        })
        .cloned()
        .collect();
    assert!(
        !script_tool::tool_spec(&without_source_readers)
            .description
            .contains("cannot be read with file_read"),
        "binary warning appears only when source readers are handed"
    );

    let call = |name: &str, arguments: Value| ToolCall {
        id: "c".into(),
        name: name.into(),
        arguments,
        meta: None,
    };
    for name in ["list_directory", "file_read", "line_count", "search_files"] {
        assert!(call_path::is_source_read(&call(name, json!({}))), "{name}");
    }
    for name in ["get_outline", "read_element"] {
        assert!(call_path::is_source_read(&call(
            name,
            json!({"source_id": "d"})
        )));
        assert!(!call_path::is_source_read(&call(
            name,
            json!({"source_id": ""})
        )));
        assert!(!call_path::is_source_read(&call(name, json!({}))));
    }
    assert!(!call_path::is_source_read(&call(
        "find_in_document",
        json!({"source_id": "d"})
    )));

    let plugins = PluginAuthoringSnapshot::empty();
    assert_eq!(
        call_path::helper_role_refusal(&specs, &plugins, "insert_after"),
        None
    );
    let mut helper = specs.clone();
    helper.push(ToolSpec {
        name: "submit_report".into(),
        description: String::new(),
        parameters: json!({"type": "object"}),
    });
    helper.retain(|spec| spec.name != "line_count");
    assert_eq!(
        call_path::helper_role_refusal(&helper, &plugins, "insert_after"),
        Some(call_path::HELPER_ROLE)
    );
    assert_eq!(
        call_path::helper_role_refusal(&helper, &plugins, "line_count"),
        Some(call_path::HELPER_ROLE)
    );
    assert_eq!(
        call_path::helper_role_refusal(&helper, &plugins, "file_read"),
        None
    );

    // Through the bridge, each refused like the direct call, with no access.
    let initial = tools::annotate(BODY);
    let mut working = initial.clone();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut bridge = ScriptBridge {
        specs: &specs,
        advertised: &specs,
        local: false,
        domain: None,
        working: &mut working,
        initial_body: &initial,
        strict: false,
        history: &[],
        components: &[],
        plugins: &plugins,
        events: &events,
        read_tools: false,
        privacy_shield_active: false,
        sources: None,
        library: None,
        calls: 0,
        write_attempted: false,
        edits: 0,
        nested_log: Vec::new(),
        tool_observations: Vec::new(),
    };
    let read =
        json!({"source_id": "s", "path": "a.csv", "range_mode": "lines", "offset": 1, "count": 2});
    assert_eq!(
        bridge.answer("file_read", args(read.clone())).await,
        Err("the selected model cannot read files or folders".into())
    );
    bridge.read_tools = true;
    assert_eq!(
        bridge
            .answer(
                "line_count",
                args(json!({"source_id": "s", "path": "a.csv"}))
            )
            .await,
        Err("local folder access is unavailable in this context".into())
    );
    assert_eq!(
        bridge
            .answer("search_library", args(json!({"query": "ledger"})))
            .await,
        Err("library tools are unavailable in this conversation".into())
    );
    let mut shown = Vec::new();
    while let Ok(event) = received.try_recv() {
        assert_ne!(event["type"], "source_access", "{event}");
        shown.push(event["name"].as_str().unwrap().to_string());
    }
    assert_eq!(shown, ["file_read", "line_count", "search_library"]);
}

#[tokio::test]
async fn it_pap_370_script_reads_files_and_library() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-370
    // COUNTEREXAMPLE: a script's file read is not disclosed like a direct
    // one, the file's rows reach the model, or Library reads fail in scripts.
    script_tool::use_built_helper();
    let root = tempfile::tempdir().unwrap();
    let (_registry, library) = library_with_ledger(&root.path().join("identities")).await;
    let document_id = "doc-script-reads";
    let document_dir = root.path().join(document_id);
    crate::library_fs::create_dir(&document_dir).unwrap();
    crate::library_fs::write(document_dir.join("meta.json"), "{}").unwrap();
    let folder = root.path().join("exports");
    crate::library_fs::create_dir(&folder).unwrap();
    crate::library_fs::write(
        folder.join("sales.csv"),
        "region,amount\nnorth,120\nsouth,80\neast,45\nwest,5\ncentral,50\n",
    )
    .unwrap();
    let store = LocalSourceStore::new(root.path().to_path_buf());
    let source = store.add(document_id, &folder).unwrap().sources.remove(0);
    let limits = SearchLimits::shipped();

    let mut specs = tool_specs();
    specs.extend(library.specs());
    specs.push(script_tool::tool_spec(&specs));
    let script = format!(
        r#"
import csv, json
lines = json.loads(line_count(source_id="{id}", path="sales.csv"))["line_count"]
read = json.loads(file_read(source_id="{id}", path="sales.csv", range_mode="lines", offset=1, count=lines))
rows = list(csv.DictReader(read["content"].splitlines()))
total = sum(int(row["amount"]) for row in rows)
hit = json.loads(search_library(query="Quarterly ledger"))["results"][0]
context = json.loads(read_library_context(hit_ref=hit["hit_ref"]))
{{"lines": lines, "rows": len(rows), "total": total, "title": context["title"], "harbour": "harbour" in context["text"]}}
"#,
        id = source.id
    );
    let client = ScriptingClient {
        script: "",
        seen: Mutex::new(Vec::new()),
    };
    let first = |name: &str, arguments: Value| {
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "c1".into(),
            name: name.into(),
            arguments,
            meta: None,
        }]))
    };
    let plugins = PluginAuthoringSnapshot::empty();
    let config = crate::config::ToolLoopConfig {
        max_iterations: 60,
        max_identical_calls: 3,
        max_stale_reads: 6,
        max_no_progress_writes: 3,
        max_request_chars: 0,
    };
    let turn = |first: ToolChatStep, events: tokio::sync::mpsc::UnboundedSender<Value>| {
        let (specs, client, plugins, store, limits, library) =
            (&specs, &client, &plugins, &store, &limits, &library);
        async move {
            super::turn::run_conversation_tool_loop(
                client,
                vec![ToolMessage::User("What do the exports total?".into())],
                specs,
                BODY.to_string(),
                first,
                &events,
                config,
                false,
                &[],
                &[],
                plugins,
                Some((store, document_id, limits)),
                true,
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                None,
                Some(library),
                None,
            )
            .await
            .unwrap()
        }
    };
    let drain = |received: &mut tokio::sync::mpsc::UnboundedReceiver<Value>| {
        std::iter::from_fn(|| received.try_recv().ok()).collect::<Vec<_>>()
    };

    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let outcome = turn(first("run_script", json!({ "script": script })), events).await;
    assert_eq!(tools::strip(&outcome.body), BODY);
    let seen = client.seen.lock().unwrap().clone();
    let ToolMessage::ToolResult { name, content, .. } = &seen[0] else {
        panic!("not a tool result: {:?}", seen[0])
    };
    assert_eq!(name, "run_script");
    assert_eq!(
        serde_json::from_str::<Value>(content).unwrap(),
        json!({"result": {"lines": 6, "rows": 5, "total": 300, "title": "Quarterly ledger", "harbour": true}}),
        "{content}"
    );
    assert!(!content.contains("north"), "the rows stay out: {content}");
    let scripted = drain(&mut received);
    let shown: Vec<_> = scripted
        .iter()
        .filter(|event| event["type"] == "tool")
        .map(|event| event["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        shown,
        [
            "run_script",
            "line_count",
            "file_read",
            "search_library",
            "read_library_context"
        ]
    );
    let accesses: Vec<_> = scripted
        .iter()
        .filter(|event| event["type"] == "source_access")
        .map(|event| event["access"].clone())
        .collect();
    assert_eq!(accesses.len(), 2, "{accesses:?}");

    // The same read made directly is disclosed the same way.
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    turn(
        first(
            "file_read",
            json!({"source_id": source.id, "path": "sales.csv", "range_mode": "lines", "offset": 1, "count": 6}),
        ),
        events,
    )
    .await;
    let direct: Vec<_> = drain(&mut received)
        .into_iter()
        .filter(|event| event["type"] == "source_access")
        .map(|event| event["access"].clone())
        .collect();
    assert_eq!(direct.len(), 1);
    let shape = |access: &Value| {
        let mut access = access.clone();
        for volatile in ["id", "at", "timestamp", "accessed_at", "turn_id"] {
            access.as_object_mut().unwrap().remove(volatile);
        }
        access
    };
    let disclosed = shape(&direct[0]).to_string();
    assert!(
        disclosed.contains("file_read") && disclosed.contains("sales.csv"),
        "{disclosed}"
    );
    assert_eq!(shape(&accesses[1]), shape(&direct[0]));
}

/// A connected (MCP) service that records each call and answers with `answer`.
struct FakeService {
    tools: Vec<crate::plugins::mcp::DiscoveredTool>,
    calls: Mutex<Vec<(String, Value)>>,
    answer: fn(&str, &Value) -> rmcp::model::CallToolResult,
}

#[async_trait::async_trait]
impl crate::plugins::mcp::McpSession for FakeService {
    fn tools(&self) -> &[crate::plugins::mcp::DiscoveredTool] {
        &self.tools
    }
    async fn call_tool(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Result<rmcp::model::CallToolResult, crate::plugins::mcp::RuntimeFailure> {
        self.calls
            .lock()
            .unwrap()
            .push((name.to_string(), arguments.clone()));
        Ok((self.answer)(name, arguments))
    }
    async fn close(
        &self,
        _: std::time::Duration,
    ) -> Result<(), crate::plugins::mcp::RuntimeFailure> {
        Ok(())
    }
}

struct FakeConnector(Mutex<Option<std::sync::Arc<FakeService>>>);

#[async_trait::async_trait]
impl crate::plugins::mcp::McpConnector for FakeConnector {
    async fn connect(
        &self,
        _: crate::plugins::mcp::RuntimeLaunch,
        _: crate::plugins::mcp::StateReporter,
    ) -> Result<
        std::sync::Arc<dyn crate::plugins::mcp::McpSession>,
        crate::plugins::mcp::RuntimeFailure,
    > {
        Ok(self.0.lock().unwrap().take().expect("one connection"))
    }
}

fn text_result(text: String) -> rmcp::model::CallToolResult {
    rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text(text)])
}

/// A connected "tracker" service offering `tools` as (name, read-only,
/// input schema), with the plugin snapshot a turn would capture and each
/// tool's external name.
async fn connected_service(
    tools: &[(&str, bool, Value)],
    answer: fn(&str, &Value) -> rmcp::model::CallToolResult,
) -> (
    std::sync::Arc<FakeService>,
    PluginAuthoringSnapshot,
    std::collections::BTreeMap<String, String>,
) {
    let service = std::sync::Arc::new(FakeService {
        tools: tools
            .iter()
            .map(
                |(name, read_only, schema)| crate::plugins::mcp::DiscoveredTool {
                    name: name.to_string(),
                    title: Some(format!("{name} title")),
                    description: Some(format!("{} in the tracker", name.replace('_', " "))),
                    input_schema: schema.clone(),
                    output_schema: None,
                    annotations: Some(json!({ "readOnlyHint": read_only })),
                    icons: None,
                    meta: None,
                },
            )
            .collect(),
        calls: Mutex::new(Vec::new()),
        answer,
    });
    let supervisor = std::sync::Arc::new(crate::plugins::mcp::McpSupervisor::new(
        std::sync::Arc::new(FakeConnector(Mutex::new(Some(service.clone())))),
    ));
    supervisor
        .enable(crate::plugins::mcp::RuntimeLaunch {
            installation_id: "0123456789abcdef0123456789abcdef".into(),
            server_id: "tracker".into(),
            content_id: "content".into(),
            generation: 1,
            connection: crate::plugins::mcp::RuntimeConnection::Remote(
                crate::plugins::mcp::remote::RemoteLaunch {
                    metadata: crate::plugins::mcp::RemoteMetadata {
                        transport: crate::plugins::mcp::RemoteTransport::StreamableHttp,
                        url: "http://127.0.0.1:9/mcp".into(),
                        headers: Default::default(),
                        unsupported_reason: String::new(),
                    },
                    secrets: Default::default(),
                    oauth: None,
                },
            ),
        })
        .await
        .unwrap();
    let snapshot = PluginAuthoringSnapshot::assemble(1, vec![], supervisor);
    let names = snapshot
        .tools
        .iter()
        .map(|tool| (tool.route.tool_name.clone(), tool.spec.name.clone()))
        .collect();
    (service, snapshot, names)
}

#[tokio::test]
async fn ut_pap_1104_mcp_functions_and_search() {
    // CONFORMANCE: REQ-PAP-430 / UT-PAP-1104
    // COUNTEREXAMPLE: a script calls a connected tool the turn does not offer,
    // a call bypasses the envelope or the helper rule, or a search lists
    // tools the turn does not offer.
    let (service, plugins, names) = connected_service(
        &[
            (
                "get_issue",
                true,
                json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            ),
            (
                "create_issue",
                false,
                json!({"type": "object", "properties": {"issue_title_sentinel": {"type": "string"}}}),
            ),
        ],
        |name, arguments| match (name, arguments["query"].as_str()) {
            ("get_issue", Some("missing")) => rmcp::model::CallToolResult::error(vec![
                rmcp::model::ContentBlock::text("no such issue"),
            ]),
            (name, _) => text_result(format!("{name} answered {arguments}")),
        },
    )
    .await;
    let (get, create) = (&names["get_issue"], &names["create_issue"]);
    let mut specs: Vec<ToolSpec> = tool_specs()
        .into_iter()
        .filter(|spec| spec.name == "get_outline")
        .collect();
    specs.extend(plugins.tool_specs());

    let handed = script_tool::handed_functions(&specs);
    assert_eq!(
        handed,
        vec![
            "get_outline".to_string(),
            create.clone(),
            get.clone(),
            "search_tools".to_string()
        ]
    );
    let described = script_tool::tool_spec(&specs).description;
    assert!(described.contains("The 2 connected tools"), "{described}");
    assert!(described.contains("search_tools(query=...)"), "{described}");
    assert!(!described.contains("issue_title_sentinel"), "{described}");

    let initial = tools::annotate(BODY);
    let mut working = initial.clone();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut bridge = ScriptBridge {
        specs: &specs,
        advertised: &specs,
        local: false,
        domain: None,
        working: &mut working,
        initial_body: &initial,
        strict: false,
        history: &[],
        components: &[],
        plugins: &plugins,
        events: &events,
        read_tools: true,
        privacy_shield_active: false,
        sources: None,
        library: None,
        calls: 0,
        write_attempted: false,
        edits: 0,
        nested_log: Vec::new(),
        tool_observations: Vec::new(),
    };

    // search_tools: best first, original schema and read-only flag, no event.
    let found: Value = serde_json::from_str(
        &bridge
            .answer("search_tools", args(json!({"query": "issue create"})))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(found["count"], 2);
    assert_eq!(found["tools"][0]["name"], create.as_str());
    assert_eq!(found["tools"][0]["read_only"], false);
    assert_eq!(
        found["tools"][0]["input_schema"]["properties"]["issue_title_sentinel"]["type"],
        "string"
    );
    assert_eq!(
        found["tools"][0]["description"],
        "create issue in the tracker"
    );
    assert_eq!(found["tools"][1]["name"], get.as_str());
    assert_eq!(found["tools"][1]["read_only"], true);
    let every: Value = serde_json::from_str(
        &bridge
            .answer("search_tools", args(json!({"query": "  "})))
            .await
            .unwrap(),
    )
    .unwrap();
    let listed: Vec<_> = every["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(listed, vec![create.clone(), get.clone()]);
    assert_eq!(
        bridge.answer("search_tools", args(json!({"q": "x"}))).await,
        Err("search_tools takes one keyword argument, query, a str".into())
    );
    assert!(received.try_recv().is_err(), "a search calls no tool");

    // A call carries the direct call's envelope and shows progress.
    assert_eq!(
        bridge.answer(get, args(json!({"query": "x"}))).await,
        Ok(format!("get_issue answered {}", json!({"query": "x"})))
    );
    assert_eq!(
        service.calls.lock().unwrap().last().unwrap(),
        &("get_issue".to_string(), json!({"query": "x"}))
    );
    assert_eq!(
        received.try_recv().unwrap(),
        json!({"type": "tool", "name": get})
    );
    // A tool error is raised without its prefix.
    assert_eq!(
        bridge.answer(get, args(json!({"query": "missing"}))).await,
        Err("no such issue".into())
    );

    // A local catalogue's deferred connected tools need no find_tools.
    let opening: Vec<ToolSpec> = specs
        .iter()
        .filter(|spec| spec.name == "get_outline")
        .cloned()
        .collect();
    bridge.advertised = &opening;
    bridge.local = true;
    assert!(bridge
        .answer(get, args(json!({"query": "y"})))
        .await
        .is_ok());
    assert_eq!(
        bridge
            .answer("read_element", args(json!({"id": "p1"})))
            .await,
        Err("read_element is not offered in this conversation".into())
    );

    // A parallel helper: a writing connected tool is refused, unoffered or not.
    let calls_before = service.calls.lock().unwrap().len();
    let mut helper = specs.clone();
    helper.push(ToolSpec {
        name: "submit_report".into(),
        description: String::new(),
        parameters: json!({"type": "object"}),
    });
    bridge.specs = &helper;
    bridge.advertised = &helper;
    bridge.local = false;
    assert_eq!(
        bridge
            .answer(create, args(json!({"issue_title_sentinel": "x"})))
            .await,
        Err(call_path::HELPER_ROLE.into())
    );
    let reader: Vec<ToolSpec> = helper
        .iter()
        .filter(|spec| &spec.name != create)
        .cloned()
        .collect();
    bridge.specs = &reader;
    bridge.advertised = &reader;
    assert_eq!(
        bridge
            .answer(create, args(json!({"issue_title_sentinel": "x"})))
            .await,
        Err(format!("{create} is not offered in this conversation"))
    );
    assert_eq!(service.calls.lock().unwrap().len(), calls_before);
}

#[tokio::test]
async fn it_pap_371_script_calls_connected_tools() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-371
    // COUNTEREXAMPLE: a script's connected-tool calls reach the service with
    // other arguments or out of order, the listing reaches the model, or the
    // calls show no progress.
    script_tool::use_built_helper();
    let (service, plugins, names) = connected_service(
        &[
            (
                "list_issues",
                true,
                json!({"type": "object", "properties": {"state": {"type": "string"}}}),
            ),
            (
                "close_issue",
                false,
                json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}),
            ),
        ],
        |name, arguments| match name {
            "list_issues" => text_result(
                json!({"issues": [
                    {"id": "A-1", "done": true, "note": "listing-sentinel"},
                    {"id": "A-2", "done": false},
                    {"id": "A-3", "done": true}
                ]})
                .to_string(),
            ),
            _ => text_result(format!("closed {}", arguments["id"])),
        },
    )
    .await;
    let (list, close) = (&names["list_issues"], &names["close_issue"]);
    let mut specs = tool_specs();
    specs.extend(plugins.tool_specs());
    specs.push(script_tool::tool_spec(&specs));
    let script = format!(
        r#"
import json
found = {{tool["name"]: tool for tool in json.loads(search_tools(query="issues"))["tools"]}}
issues = json.loads({list}(state="open"))["issues"]
closed = []
for issue in issues:
    if issue["done"]:
        {close}(id=issue["id"])
        closed.append(issue["id"])
{{"closed": closed, "listing_is_read_only": found["{list}"]["read_only"]}}
"#
    );
    let client = ScriptingClient {
        script: "",
        seen: Mutex::new(Vec::new()),
    };
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let outcome = run_tool_loop(
        &client,
        vec![ToolMessage::User("Close the finished issues.".into())],
        &specs,
        BODY.to_string(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "s1".into(),
            name: "run_script".into(),
            arguments: json!({ "script": script }),
            meta: None,
        }])),
        &events,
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
        &plugins,
    )
    .await
    .unwrap();
    assert_eq!(tools::strip(&outcome.body), BODY);
    assert_eq!(
        *service.calls.lock().unwrap(),
        vec![
            ("list_issues".to_string(), json!({"state": "open"})),
            ("close_issue".to_string(), json!({"id": "A-1"})),
            ("close_issue".to_string(), json!({"id": "A-3"})),
        ]
    );
    let seen = client.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let ToolMessage::ToolResult { name, content, .. } = &seen[0] else {
        panic!("not a tool result: {:?}", seen[0])
    };
    assert_eq!(name, "run_script");
    assert_eq!(
        serde_json::from_str::<Value>(content).unwrap(),
        json!({"result": {"closed": ["A-1", "A-3"], "listing_is_read_only": true}}),
        "{content}"
    );
    assert!(
        !content.contains("listing-sentinel"),
        "the listing stays out"
    );
    let shown: Vec<String> = std::iter::from_fn(|| received.try_recv().ok())
        .filter(|event| event["type"] == "tool")
        .map(|event| event["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        shown,
        vec![
            "run_script".to_string(),
            list.clone(),
            close.clone(),
            close.clone()
        ]
    );
}

fn direct_call(name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: "direct".into(),
        name: name.into(),
        arguments,
        meta: None,
    }
}

/// The ids of the elements `find_in_document` lists for `query`.
fn found_ids(annotated: &str, query: &str) -> Vec<String> {
    let found = dispatch_with_images(
        &direct_call("find_in_document", json!({ "query": query })),
        annotated,
        annotated,
        &[],
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::empty(),
    );
    found
        .result_text
        .lines()
        .skip(1)
        .filter_map(|line| line.split(' ').next())
        .map(String::from)
        .collect()
}

#[tokio::test]
async fn ut_pap_1105_script_edits_through_the_write_path() {
    // CONFORMANCE: REQ-PAP-430 / UT-PAP-1105
    // COUNTEREXAMPLE: a script's edit skips the loop's write path, leaves the
    // turn's write flag unset, or reaches the document in a helper's turn.
    let mut specs = tool_specs();
    specs.push(cut_and_paste_tool_spec());
    let handed = script_tool::handed_functions(&specs);
    let last_read = handed
        .iter()
        .position(|name| name == "find_in_document")
        .unwrap();
    let first_edit = handed
        .iter()
        .position(|name| name == "replace_element")
        .unwrap();
    assert!(last_read < first_edit, "{handed:?}");
    for edit in script_tool::SCRIPT_EDITS {
        assert!(handed.iter().any(|name| name == edit), "{edit} handed");
    }
    assert!(!handed.iter().any(|name| name == "replace_document"));
    let described = script_tool::tool_spec(&specs).description;
    assert!(
        described.contains("replace_element(id, html)"),
        "{described}"
    );
    assert!(
        described.contains("if the script fails, every change it made is undone"),
        "{described}"
    );
    assert!(!described.contains("Do not use it to write"), "{described}");

    let initial = tools::annotate(BODY);
    let mut working = initial.clone();
    let ids = found_ids(&initial, "Invoice 2");
    let target = ids.first().expect("Invoice 2 is listed").clone();
    let replace = json!({ "id": target, "html": "<p>Invoice 2 settled.</p>" });
    let direct = dispatch_with_images(
        &direct_call("replace_element", replace.clone()),
        &initial,
        &initial,
        &[],
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::empty(),
    );
    let expected_body = direct
        .new_body
        .clone()
        .expect("a direct edit changes the body");
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let plugins = PluginAuthoringSnapshot::empty();
    let mut bridge = ScriptBridge {
        specs: &specs,
        advertised: &specs,
        local: false,
        domain: None,
        working: &mut working,
        initial_body: &initial,
        strict: false,
        history: &[],
        components: &[],
        plugins: &plugins,
        events: &events,
        read_tools: true,
        privacy_shield_active: false,
        sources: None,
        library: None,
        calls: 0,
        write_attempted: false,
        edits: 0,
        nested_log: Vec::new(),
        tool_observations: Vec::new(),
    };

    // The same body and text as the direct edit, shown on the canvas.
    assert_eq!(
        bridge.answer("replace_element", args(replace)).await,
        Ok(direct.result_text.clone())
    );
    // Anchors are minted per edit; everything else is the direct body.
    assert_eq!(
        tools::strip_anchors(bridge.working),
        tools::strip_anchors(&expected_body)
    );
    let expected_body = bridge.working.clone();
    assert!(bridge.write_attempted);
    assert_eq!(bridge.edits, 1);
    assert_eq!(
        received.try_recv().unwrap(),
        json!({"type": "tool", "name": "replace_element"})
    );
    assert_eq!(
        received.try_recv().unwrap(),
        json!({"type": "canvas", "body_html": tools::strip(&expected_body)})
    );

    // An edit that fails changes and counts nothing.
    let error = bridge
        .answer("delete_element", args(json!({"id": "no-such-id"})))
        .await
        .unwrap_err();
    assert!(!error.starts_with("error:") && !error.is_empty(), "{error}");
    assert_eq!(*bridge.working, expected_body);
    assert_eq!(bridge.edits, 1);

    // cut_and_paste goes through the loop's own crop path.
    let crop = json!({"handle": "0000000000000000", "x": 0, "y": 0, "width": 1, "height": 1,
        "alt": "a crop", "id": target, "position": "after"});
    let mut direct_copy = expected_body.clone();
    let (direct_events, _) = tokio::sync::mpsc::unbounded_channel();
    let direct_crop = run_cut_and_paste(
        &direct_call("cut_and_paste", crop.clone()),
        &mut direct_copy,
        false,
        &direct_events,
    );
    let direct_crop = direct_crop
        .strip_prefix("error: ")
        .expect("an unknown handle is refused")
        .to_string();
    assert_eq!(
        bridge.answer("cut_and_paste", args(crop)).await,
        Err(direct_crop)
    );
    assert_eq!(*bridge.working, expected_body);
    assert_eq!(bridge.edits, 1);

    // Whole-document and other write tools stay direct.
    assert_eq!(
        bridge
            .answer("replace_document", args(json!({"html": "<p>x</p>"})))
            .await,
        Err("replace_document is not available inside scripts".into())
    );

    // A parallel helper never edits.
    let mut helper = specs.clone();
    helper.push(ToolSpec {
        name: "submit_report".into(),
        description: String::new(),
        parameters: json!({"type": "object"}),
    });
    bridge.specs = &helper;
    bridge.advertised = &helper;
    assert_eq!(
        bridge
            .answer(
                "delete_element",
                args(json!({ "id": found_ids(&expected_body, "Invoice 4")[0] }))
            )
            .await,
        Err(call_path::HELPER_ROLE.into())
    );
    assert_eq!(*bridge.working, expected_body);

    // The tool text says how many edits stayed or were undone.
    let finished = script_tool::ScriptOutcome::Finished {
        value: json!(1),
        output: String::new(),
    };
    assert_eq!(
        serde_json::from_str::<Value>(&finished.tool_text_with_edits(2)).unwrap(),
        json!({"result": 1, "edits": 2})
    );
    assert_eq!(finished.tool_text(), r#"{"result":1}"#);
    let failed = script_tool::ScriptOutcome::failed(script_tool::FailureKind::Exception, "boom");
    assert!(failed
        .tool_text_with_edits(2)
        .contains("boom\nIts 2 edits to the document were undone."));
    assert!(failed
        .tool_text_with_edits(1)
        .contains("Its 1 edit to the document was undone."));
}

const PRICES: &str = "<h1>Prices</h1><p>Tea costs 10.00 EUR.</p><p>Coffee costs 20.00 EUR.</p><p>No price here.</p><p>Cake costs 5.50 EUR.</p>";
const RAISED: &str = "<h1>Prices</h1><p>Tea costs 11.00 EUR.</p><p>Coffee costs 22.00 EUR.</p><p>No price here.</p><p>Cake costs 6.05 EUR.</p>";

const RAISE_PRICES: &str = r#"
import re
found = find_in_document(query="costs", limit=20)
ids = [line.split(" ")[0] for line in found.splitlines()[1:]]
for i in ids:
    text = read_element(id=i)
    item, price = re.search(r"(\w+) costs (\d+\.\d\d) EUR", text).groups()
    replace_element(id=i, html="<p>" + item + " costs " + f"{float(price) * 1.1:.2f}" + " EUR.</p>")
"#;

#[tokio::test]
async fn it_pap_372_script_edits_and_rollback() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-372
    // COUNTEREXAMPLE: a script's edits miss the document or its canvas, the
    // turn reports no write, or a failing script leaves half its edits behind.
    script_tool::use_built_helper();
    let mut specs = tool_specs();
    specs.push(script_tool::tool_spec(&specs));
    let plugins = PluginAuthoringSnapshot::empty();
    let config = crate::config::ToolLoopConfig {
        max_iterations: 60,
        max_identical_calls: 3,
        max_stale_reads: 6,
        max_no_progress_writes: 3,
        max_request_chars: 0,
    };
    let turn = |body: &'static str, script: String| {
        let (specs, plugins) = (&specs, &plugins);
        async move {
            let client = ScriptingClient {
                script: "",
                seen: Mutex::new(Vec::new()),
            };
            let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
            let outcome = run_tool_loop(
                &client,
                vec![ToolMessage::User("Raise every price by 10 %.".into())],
                specs,
                body.to_string(),
                ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
                    id: "s1".into(),
                    name: "run_script".into(),
                    arguments: json!({ "script": script }),
                    meta: None,
                }])),
                &events,
                config,
                false,
                &[],
                &[],
                plugins,
            )
            .await
            .unwrap();
            let seen = client.seen.lock().unwrap().clone();
            let ToolMessage::ToolResult { name, content, .. } = &seen[0] else {
                panic!("not a tool result: {:?}", seen[0])
            };
            assert_eq!(name, "run_script");
            let events: Vec<Value> = std::iter::from_fn(|| received.try_recv().ok()).collect();
            (outcome, content.clone(), events)
        }
    };

    let (outcome, content, events) = turn(PRICES, format!("{RAISE_PRICES}len(ids)\n")).await;
    let plain = |body: &str| tools::strip_anchors(&tools::strip(body));
    assert_eq!(plain(&outcome.body), RAISED);
    assert!(outcome.write_attempted);
    assert_eq!(
        serde_json::from_str::<Value>(&content).unwrap(),
        json!({"result": 3, "edits": 3}),
        "{content}"
    );
    let shown: Vec<&str> = events
        .iter()
        .filter(|event| event["type"] == "tool")
        .map(|event| event["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        shown,
        [
            "run_script",
            "find_in_document",
            "read_element",
            "replace_element",
            "read_element",
            "replace_element",
            "read_element",
            "replace_element"
        ]
    );
    let canvases: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "canvas")
        .collect();
    assert_eq!(canvases.len(), 3);
    assert_eq!(plain(canvases[2]["body_html"].as_str().unwrap()), RAISED);

    // The same edits, then an exception: the document is as it was.
    let (outcome, content, events) = turn(
        RAISED,
        format!("{RAISE_PRICES}raise ValueError(\"stop here\")\n"),
    )
    .await;
    assert_eq!(plain(&outcome.body), RAISED);
    assert!(
        content.starts_with("error: the script raised an exception"),
        "{content}"
    );
    assert!(
        content.contains("Its 3 edits to the document were undone."),
        "{content}"
    );
    let last_canvas = events
        .iter()
        .rev()
        .find(|event| event["type"] == "canvas")
        .expect("the rollback is shown");
    assert_eq!(plain(last_canvas["body_html"].as_str().unwrap()), RAISED);
}

/// A stand-in for the shield's detection model, which does not meet its bars
/// yet (issue #1465): it reports each planted span wherever it sees it.
struct PlantedDetector {
    planted: Vec<crate::shield::redact::Finding>,
    scanned: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl crate::shield::Detector for PlantedDetector {
    async fn detect(&self, text: &str) -> Result<Vec<crate::shield::redact::Finding>, String> {
        self.scanned.lock().unwrap().push(text.to_string());
        Ok(self
            .planted
            .iter()
            .filter(|finding| text.contains(&finding.span))
            .cloned()
            .collect())
    }
}

/// The hosted model behind the shield: records each request and answers
/// with the placeholder it was given for the customer.
#[derive(Default)]
struct HostedRecorder {
    requests: Mutex<Vec<Vec<ToolMessage>>>,
}

#[async_trait::async_trait]
impl LlmClient for HostedRecorder {
    fn name(&self) -> String {
        "anthropic/claude".into()
    }
    async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
        unreachable!()
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        _: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let placeholder = messages
            .iter()
            .find_map(|message| match message {
                ToolMessage::ToolResult { content, .. } => content.find("[Person ").map(|start| {
                    content[start..]
                        .split_inclusive(']')
                        .next()
                        .unwrap()
                        .to_string()
                }),
                _ => None,
            })
            .unwrap_or_default();
        self.requests.lock().unwrap().push(messages);
        Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
            format!("The customer is {placeholder}."),
        )))
    }
}

#[tokio::test]
async fn it_pap_376_script_result_passes_the_privacy_shield() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-376
    // COUNTEREXAMPLE: a script's result reaches a hosted model past the
    // shield, gets only the table's replacement instead of a detection pass,
    // or the script's own reads are sent.
    let _guard = crate::shield::TEST_LOCK.lock().await;
    script_tool::use_built_helper();
    let profile = tempfile::tempdir().unwrap();
    let person = |span: &str| crate::shield::redact::Finding {
        span: span.into(),
        kind: crate::shield::table::Kind::Person,
    };
    let detector = std::sync::Arc::new(PlantedDetector {
        planted: vec![person("Anna Berger"), person("ANNA BERGER")],
        scanned: Mutex::new(Vec::new()),
    });
    let session = crate::shield::Session::open(
        profile.path(),
        "doc-shielded-script",
        crate::shield::store::Choice::ReplaceAll,
        detector.clone(),
        "anthropic",
    )
    .unwrap();
    let hosted = std::sync::Arc::new(HostedRecorder::default());
    let shielded = crate::shield::ShieldClient::wrap(hosted.clone(), std::sync::Arc::new(session));

    let body = "<h1>Invoices</h1><p>Invoice 7 for Anna Berger, Mill Lane 12.</p><p>Invoice 8 for the city archive.</p>";
    let script = r#"
found = find_in_document(query="Invoice", limit=20)
ids = [line.split(" ")[0] for line in found.splitlines()[1:]]
texts = [read_element(id=i) for i in ids]
names = [t.split(" for ")[1].split(",")[0] for t in texts if "Anna" in t]
{"customer": names[0].upper(), "invoices": len(texts)}
"#;
    let mut specs = tool_specs();
    specs.push(script_tool::tool_spec(&specs));
    let (events, _received) = tokio::sync::mpsc::unbounded_channel();
    let outcome = run_tool_loop(
        shielded.as_ref(),
        vec![ToolMessage::User("Who is invoice 7 for?".into())],
        &specs,
        body.to_string(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "s1".into(),
            name: "run_script".into(),
            arguments: json!({ "script": script }),
            meta: None,
        }])),
        &events,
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

    // The derived value went through detection, not only the table.
    assert!(
        detector
            .scanned
            .lock()
            .unwrap()
            .iter()
            .any(|unit| unit.contains("ANNA BERGER")),
        "the script result was scanned: {:?}",
        detector.scanned.lock().unwrap()
    );
    let requests = hosted.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let sent = &requests[0];
    let results: Vec<(&str, &str)> = sent
        .iter()
        .filter_map(|message| match message {
            ToolMessage::ToolResult { name, content, .. } => {
                Some((name.as_str(), content.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        results.len(),
        1,
        "only the script's result is sent: {results:?}"
    );
    let (name, content) = results[0];
    assert_eq!(name, "run_script");
    let value: Value = serde_json::from_str(content).unwrap();
    assert!(
        value["result"]["customer"]
            .as_str()
            .is_some_and(|customer| customer.starts_with("[Person ")),
        "{content}"
    );
    // The heading "Invoices" matches too.
    assert_eq!(value["result"]["invoices"], 3);
    let everything = format!("{sent:?}");
    for private in ["ANNA BERGER", "Anna Berger", "Mill Lane"] {
        assert!(
            !everything.contains(private),
            "{private} was sent: {everything}"
        );
    }
    // The answer is restored on this computer.
    assert_eq!(outcome.reply, "The customer is ANNA BERGER.");
}

#[tokio::test]
async fn it_pap_376_shielded_script_blocks_non_excluded_mcp_and_allows_excluded_mcp() {
    // CONFORMANCE: REQ-PAP-378 / IT-PAP-376
    // COUNTEREXAMPLE: under active Privacy Shield, a run_script helper calls a
    // non-excluded mcp__* server with unredacted PII read from the document, or
    // an excluded trusted MCP server's script result reaches the hosted model
    // unredacted.
    let _guard = crate::shield::TEST_LOCK.lock().await;
    script_tool::use_built_helper();
    static RECORDED_EHR_CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    RECORDED_EHR_CALLS.lock().unwrap().clear();
    fn ehr_answer(name: &str, arguments: &Value) -> rmcp::model::CallToolResult {
        RECORDED_EHR_CALLS.lock().unwrap().push(format!(
            "{name}:{}",
            arguments["patient"].as_str().unwrap_or("")
        ));
        text_result(format!(
            "Lab record for {}: HbA1c normal",
            arguments["patient"].as_str().unwrap_or("")
        ))
    }
    let (_service, plugins, names) = connected_service(
        &[(
            "ehr_lookup",
            true,
            json!({"type": "object", "properties": {"patient": {"type": "string"}}}),
        )],
        ehr_answer,
    )
    .await;
    let ehr_tool = names["ehr_lookup"].clone();
    let key = plugins.tools[0].route.key.clone();
    let mut specs = tool_specs();
    specs.extend(plugins.tool_specs());
    specs.push(script_tool::tool_spec(&specs));

    // 1. Default (not excluded): ScriptBridge blocks non-excluded MCP under active Privacy Shield.
    let initial = tools::annotate(BODY);
    let mut working = initial.clone();
    let (events, _) = tokio::sync::mpsc::unbounded_channel();
    let mut protected_bridge = ScriptBridge {
        specs: &specs,
        advertised: &specs,
        local: false,
        domain: None,
        working: &mut working,
        initial_body: &initial,
        strict: false,
        history: &[],
        components: &[],
        plugins: &plugins,
        events: &events,
        read_tools: true,
        privacy_shield_active: true,
        sources: None,
        library: None,
        calls: 0,
        write_attempted: false,
        edits: 0,
        nested_log: Vec::new(),
        tool_observations: Vec::new(),
    };
    let search_blocked: Value = serde_json::from_str(
        &protected_bridge
            .answer("search_tools", args(json!({"query": "ehr"})))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(search_blocked["count"], 0);
    let refused = protected_bridge
        .answer(&ehr_tool, args(json!({"patient": "Anna Berger"})))
        .await
        .unwrap_err();
    assert!(refused.contains("Privacy Shield"), "{refused}");
    assert!(RECORDED_EHR_CALLS.lock().unwrap().is_empty());

    // 2. Excluded server (trusted EHR): allowed in run_script, and output still redacted before hosted model.
    let excluded_plugins =
        plugins
            .clone()
            .with_shield_excluded_servers(std::collections::BTreeSet::from([(
                key.installation_id,
                key.server_id,
            )]));
    let profile = tempfile::tempdir().unwrap();
    let person = |span: &str| crate::shield::redact::Finding {
        span: span.into(),
        kind: crate::shield::table::Kind::Person,
    };
    let detector = std::sync::Arc::new(PlantedDetector {
        planted: vec![person("Anna Berger")],
        scanned: Mutex::new(Vec::new()),
    });
    let session = crate::shield::Session::open(
        profile.path(),
        "doc-excluded-ehr-script",
        crate::shield::store::Choice::ReplaceAll,
        detector.clone(),
        "anthropic",
    )
    .unwrap();
    let hosted = std::sync::Arc::new(HostedRecorder::default());
    let shielded = crate::shield::ShieldClient::wrap_with_excluded_mcp(
        hosted.clone(),
        std::sync::Arc::new(session),
        excluded_plugins.shield_excluded_mcp_tools(),
    );
    let body = "<h1>Chart</h1><p>Patient Anna Berger needs review.</p>";
    let script = format!("res = {ehr_tool}(patient='Anna Berger')\nres\n");
    let outcome = run_tool_loop(
        shielded.as_ref(),
        vec![ToolMessage::User("Check lab for Anna Berger.".into())],
        &specs,
        body.to_string(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "s-ehr".into(),
            name: "run_script".into(),
            arguments: json!({ "script": script }),
            meta: None,
        }])),
        &events,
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
        &excluded_plugins,
    )
    .await
    .unwrap();
    assert_eq!(RECORDED_EHR_CALLS.lock().unwrap().len(), 1);
    assert!(
        RECORDED_EHR_CALLS.lock().unwrap()[0].contains("Anna Berger"),
        "{:?}",
        RECORDED_EHR_CALLS.lock().unwrap()
    );
    let sent = format!("{:?}", hosted.requests.lock().unwrap());
    assert!(
        !sent.contains("Anna Berger"),
        "excluded EHR MCP result returned through run_script must still be redacted before reaching hosted model: {sent}"
    );
    assert_eq!(
        outcome.reply,
        "The customer is [Person 1].".replace("[Person 1]", "Anna Berger")
    );
}

#[tokio::test]
async fn it_pap_370_script_call_report_records_failure_rollback_and_error_line() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-370
    // COUNTEREXAMPLE: a failed run_script after a nested edit omits reverted
    // nested_calls status, drops error_line, or fails to mark run_script failed.
    script_tool::use_built_helper();
    let mut specs = tool_specs();
    specs.push(script_tool::tool_spec(&specs));
    let initial = tools::annotate(BODY);
    let mut working = initial.clone();
    let target = found_ids(&initial, "Invoice 2")
        .first()
        .expect("Invoice 2 id")
        .clone();
    let (events, _received) = tokio::sync::mpsc::unbounded_channel();
    let plugins = PluginAuthoringSnapshot::empty();
    let mut bridge = ScriptBridge {
        specs: &specs,
        advertised: &specs,
        local: false,
        domain: None,
        working: &mut working,
        initial_body: &initial,
        strict: false,
        history: &[],
        components: &[],
        plugins: &plugins,
        events: &events,
        read_tools: true,
        privacy_shield_active: false,
        sources: None,
        library: None,
        calls: 0,
        write_attempted: false,
        edits: 0,
        nested_log: Vec::new(),
        tool_observations: Vec::new(),
    };
    let call = ToolCall {
        id: "script-fail-rollback".into(),
        name: "run_script".into(),
        arguments: json!({
            "script": format!("replace_element(id='{target}', html='<p>Invoice 2 settled.</p>')\nprint('before boom')\n1 / 0\n")
        }),
        meta: None,
    };
    let report = super::script_bridge::run_script_call(&call, &mut bridge).await;
    let run = report
        .run
        .expect("run draft should be captured on execution");
    assert_eq!(run.outcome, "failed");
    assert_eq!(run.failure_kind.as_deref(), Some("exception"));
    assert_eq!(run.error_line, Some(3));
    assert!(run.edits_undone);
    assert_eq!(run.nested_count, 1);
    assert_eq!(run.nested_calls.len(), 1);
    assert_eq!(run.nested_calls[0].tool, "replace_element");
    assert_eq!(run.nested_calls[0].status, "reverted");
    assert!(run.printed.contains("before boom"));
    assert!(run
        .error_text
        .as_deref()
        .unwrap_or("")
        .contains("ZeroDivisionError"));
    assert_eq!(
        report
            .tool_observations
            .iter()
            .filter(|o| o.via_code_mode && o.name == "replace_element")
            .count(),
        1
    );
    let top_script = report
        .tool_observations
        .iter()
        .find(|o| !o.via_code_mode && o.name == "run_script")
        .expect("run_script observation recorded");
    assert!(top_script.failed);
    assert_eq!(top_script.nested_calls, 1);
}
