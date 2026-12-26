use super::prompt::{
    AUTHORING_EXPERT_RULE, DOCUMENT_STATE_RULE, EMBED_IMAGES_RULE, LAYOUT_INSPECTION_RULE,
    PARALLEL_LANGUAGE_RULE, PURE_JS_RULE, SAFE_CONTENT_RULE,
};
use super::tool_loop::{watchdog_user_message, LoopGuardReason};
use super::*;
use crate::llm::{ChatRequest, ScriptedClient, TokenStream, ToolCall};
use crate::plugins::authoring::{PluginAuthoringSnapshot, SkillDiscoveryRoute};
use crate::plugins::skills::SkillCatalog as PluginSkillCatalog;
use crate::store::{Document, DocumentMeta};
use base64::Engine;
use model_tools::configure_skill_tool_specs;
use model_tools::website_tool_specs;
use turn::{run_tool_loop_with_sources_and_browser, BrowserContext};

/// Engine selection is process-wide. Run these fixtures alone, never switch
/// the engine underneath other authoring tests in the parent harness.
fn run_in_process_fixture(test: &str) -> bool {
    const CHILD: &str = "PAPYRUS_AUTHORING_ENGINE_TEST_CHILD";
    const RECEIPT: &str = "PAPYRUS_AUTHORING_ENGINE_TEST_RECEIPT";
    let test = test
        .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
        .expect("module_path starts with the test crate");
    if std::env::var(CHILD).as_deref() == Ok(test) {
        crate::library_fs::write(std::env::var_os(RECEIPT).expect("child receipt path"), test)
            .unwrap();
        crate::native_engine::install(crate::native_engine::NativeEngineKind::MistralRs);
        return true;
    }
    let receipt = tempfile::NamedTempFile::new().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD, test)
        .env(RECEIPT, receipt.path())
        .spawn()
        .expect("start isolated native-engine fixture");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "isolated fixture {test} failed: {status}");
            assert_eq!(
                crate::library_fs::read_to_string(receipt.path()).unwrap(),
                test,
                "an empty exact-test selection is not a passing fixture"
            );
            return false;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().expect("stop only timed-out test child");
            child.wait().unwrap();
            panic!("isolated fixture {test} stalled beyond 60 seconds");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

struct CaptureInsertClient {
    calls: std::sync::atomic::AtomicUsize,
    received: std::sync::Mutex<Vec<Vec<ToolMessage>>>,
}

#[async_trait::async_trait]
impl LlmClient for CaptureInsertClient {
    fn name(&self) -> String {
        "capture-insert".into()
    }

    fn supports_tools(&self) -> bool {
        true
    }

    async fn chat_stream(&self, _request: ChatRequest) -> Result<TokenStream, LlmError> {
        Ok(Box::pin(futures::stream::empty()))
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        _tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.received.lock().unwrap().push(messages.clone());
        let step = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if step == 0 {
            let result = messages
                .iter()
                .rev()
                .find_map(|message| match message {
                    ToolMessage::FileResult { name, content, .. } if name == "open_website" => {
                        serde_json::from_str::<serde_json::Value>(content).ok()
                    }
                    _ => None,
                })
                .expect("website FileResult metadata");
            let source_id = result
                .pointer("/insert_image/source_id")
                .or_else(|| result.get("capture_id"))
                .and_then(|value| value.as_str())
                .expect("capture insertion source id");
            return Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
                ToolCall {
                    id: "insert-capture".into(),
                    name: "insert_image".into(),
                    arguments: json!({
                        "source_id": source_id,
                        "path": "",
                        "alt": "Example Domain website capture"
                    }),
                    meta: None,
                },
            ])));
        }
        Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
            "Captured and inserted the website once.".into(),
        )))
    }
}

fn test_loop_config() -> ToolLoopConfig {
    ToolLoopConfig {
        max_iterations: 60,
        max_identical_calls: 3,
        max_stale_reads: 6,
        max_no_progress_writes: 3,
        max_request_chars: 0,
    }
}

#[tokio::test]
async fn ut_pap_205_finish_check_rejects_twice_then_stops_honestly() {
    // CONFORMANCE: REQ-PAP-177 / UT-PAP-205
    // COUNTEREXAMPLE: Papyrus checks a provisional tool step, accepts an
    // invalid finished document, retries forever, discards edits at the retry
    // cap, or rewrites an unchanged legacy document during a read-only turn.
    let body = concat!(
        "<h1>Legacy</h1>",
        "<script>let snapshot=papyrus.state.get();function save(){papyrus.state.set(snapshot);}</script>",
        "<p>Original</p>",
        "<script type=\"application/json\" data-papyrus-state>{\"name\":\"Ada\",\"other\":7}</script>"
    )
    .to_string();
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message("I am finished.".into()),
        ToolChatResponse::Calls(vec![call(
            "edit_script",
            json!({
                "id": "p2",
                "edits": [{
                    "old_code": "papyrus.state.set(snapshot)",
                    "new_code": "papyrus.state.set('name', snapshot.name)"
                }]
            }),
        )]),
        ToolChatResponse::Message("Done after repairing the old save call.".into()),
    ]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("Revise the paragraph".into())],
        &tool_specs(),
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_element",
            json!({"id": "p3", "html": "<p>Requested provisional edit</p>"}),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("the model repairs and completes the turn");
    drop(tx);

    assert!(result.body.contains("Requested provisional edit"));
    assert!(result
        .body
        .contains("papyrus.state.set('name', snapshot.name)"));
    assert!(result.body.contains(r#"{"name":"Ada","other":7}"#));
    assert_eq!(crate::javascript_state::violation(&result.body), None);

    let requests = client.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        !requests[0].iter().any(|message| matches!(
            message,
            ToolMessage::User(content) if content.contains("JavaScript document-state violation")
        )),
        "the provisional edit is allowed before the model attempts to finish"
    );
    let feedback = requests[1]
        .iter()
        .find_map(|message| match message {
            ToolMessage::User(content)
                if content.contains("JavaScript document-state violation") =>
            {
                Some(content)
            }
            _ => None,
        })
        .expect("the rejected final answer is explained to the model");
    assert!(
        feedback.contains("when you said you were finished"),
        "{feedback}"
    );
    assert!(feedback.contains("set(path, value)"), "{feedback}");
    assert!(
        feedback.contains("1 correction attempt remains"),
        "{feedback}"
    );

    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    let canvas_bodies = events
        .iter()
        .filter(|event| event["type"] == "canvas")
        .map(|event| event["body_html"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(canvas_bodies.len(), 2, "both provisional steps render");
    assert!(canvas_bodies[0].contains("Requested provisional edit"));
    assert!(canvas_bodies[0].contains("set(snapshot)"));
    assert!(canvas_bodies[1].contains("set('name', snapshot.name)"));
    assert!(
        events
            .iter()
            .any(|event| { event["type"] == "tool" && event["name"] == "edit_script" }),
        "the rejected streamed draft is cleared at the correction boundary"
    );

    let compliant = concat!(
        "<h1>Current</h1>",
        "<script>papyrus.state.set('name', 'Ada')</script>"
    )
    .to_string();
    let aliasing = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message("finished once".into()),
        ToolChatResponse::Message("finished twice".into()),
        ToolChatResponse::Message("finished three times".into()),
    ]);
    let (alias_tx, mut alias_rx) = tokio::sync::mpsc::unbounded_channel();
    let alias_result = run_tool_loop(
        &aliasing,
        vec![ToolMessage::User("Use an alias".into())],
        &tool_specs(),
        compliant.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "edit_script",
            json!({
                "id": "p2",
                "edits": [{
                    "old_code": "papyrus.state.set('name', 'Ada')",
                    "new_code": "const state = papyrus.state; state.set('name', 'Ada')"
                }]
            }),
        )])),
        &alias_tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("the bounded correction gate preserves unresolved edits");
    drop(alias_tx);
    assert!(alias_result.body.contains("const state = papyrus.state"));
    assert!(alias_result.watchdog_stopped);
    assert!(!alias_result.interrupted);
    assert!(alias_result
        .reply
        .contains("after two automatic correction attempts"));
    assert!(alias_result.reply.contains("Switch models"));
    let alias_requests = aliasing.requests();
    assert_eq!(alias_requests.len(), 3, "there is no fourth model request");
    assert_eq!(
        alias_requests
            .iter()
            .filter(|request| request.iter().any(|message| matches!(
                message,
                ToolMessage::User(content)
                    if content.contains("JavaScript document-state violation")
            )))
            .count(),
        2,
        "exactly two correction requests reach the model"
    );
    let alias_events = std::iter::from_fn(|| alias_rx.try_recv().ok()).collect::<Vec<_>>();
    let stopped = alias_events
        .iter()
        .find(|event| event["type"] == "loop_watchdog" && event["reason"] == "state_compliance")
        .expect("the bounded unresolved outcome is observable");
    assert_eq!(stopped["limit"], 2);
    assert_eq!(stopped["attempts"], 2);
    assert_eq!(stopped["changed"], true);

    let failing = ScriptedClient::with_tools(vec![ToolChatResponse::Message(
        "finished while invalid".into(),
    )]);
    let (failure_tx, _failure_rx) = tokio::sync::mpsc::unbounded_channel();
    let failed_correction = run_tool_loop(
        &failing,
        vec![ToolMessage::User("Use an alias".into())],
        &tool_specs(),
        compliant,
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "edit_script",
            json!({
                "id": "p2",
                "edits": [{
                    "old_code": "papyrus.state.set('name', 'Ada')",
                    "new_code": "const state = papyrus.state; state.set('name', 'Ada')"
                }]
            }),
        )])),
        &failure_tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("provider failure during correction keeps provisional work");
    assert!(failed_correction.interrupted);
    assert!(failed_correction
        .body
        .contains("const state = papyrus.state"));
    assert_eq!(failed_correction.reply, INTERRUPTED_REPLY);

    let read_only = ScriptedClient::with_tools(vec![]);
    let (read_tx, _read_rx) = tokio::sync::mpsc::unbounded_channel();
    let unchanged = run_tool_loop(
        &read_only,
        vec![ToolMessage::User("What does this document do?".into())],
        &tool_specs(),
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Message("It stores a name.".into())),
        &read_tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("unchanged legacy documents remain readable");
    assert_eq!(unchanged.body, body);
    assert_eq!(unchanged.reply, "It stores a name.");
    assert!(!unchanged.write_attempted);
    assert!(read_only.requests().is_empty());
}

#[tokio::test]
async fn it_pap_180_one_consent_multiple_native_website_captures() {
    // CONFORMANCE: REQ-PAP-272 / IT-PAP-180
    // COUNTEREXAMPLE: a site request bypasses chat consent, omits its bounded
    // native request, or returns PNG bytes as text instead of model image input.
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-hidden-browser";
    let (sources, _, _) = upload_fixture(&temp, document_id, "unused.txt", b"x");
    let browser = sources.website_browser();
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["image/png".into()],
    };
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Calls(vec![ToolCall {
            id: "open-two".into(),
            name: "open_website".into(),
            arguments: json!({ "url": "https://8.8.8.8" }),
            meta: None,
        }]),
        ToolChatResponse::Calls(vec![ToolCall {
            id: "inspect-end".into(),
            name: "inspect_website".into(),
            arguments: json!({ "position": "end" }),
            meta: None,
        }]),
        ToolChatResponse::Message("done".into()),
    ]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let native = async {
        let mut consent_count = 0usize;
        let mut request_count = 0usize;
        loop {
            let event = rx.recv().await.expect("turn event");
            match event["type"].as_str() {
                Some("website_consent_required") => {
                    consent_count += 1;
                    browser
                        .decide_consent(
                            document_id,
                            event["request_id"].as_str().unwrap(),
                            crate::website_browser::WebsiteConsentDecision::Chat,
                        )
                        .unwrap();
                }
                Some("website_browser_request") => {
                    assert_eq!(consent_count, 1, "site was prompted separately");
                    request_count += 1;
                    let request = &event["request"];
                    assert_eq!(request["protocol_version"], 1);
                    assert_eq!(request["viewport_width"], 1280);
                    assert_eq!(request["viewport_height"], 900);
                    assert_eq!(
                        request["action"]["action"],
                        if request_count < 3 { "open" } else { "inspect" }
                    );
                    if request_count == 3 {
                        assert_eq!(request["action"]["position"], "end");
                    }
                    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
                    png.extend_from_slice(&1280u32.to_be_bytes());
                    png.extend_from_slice(&900u32.to_be_bytes());
                    browser
                        .resolve(
                            document_id,
                            request["request_id"].as_str().unwrap(),
                            if request_count == 2 {
                                "https://8.8.8.8/"
                            } else {
                                "https://example.com/"
                            }
                            .into(),
                            format!("Capture {request_count}"),
                            1280,
                            900,
                            1800,
                            if request_count == 3 { 900 } else { 0 },
                            png,
                        )
                        .unwrap();
                }
                Some("website_capture") if request_count == 3 => {
                    assert_eq!(consent_count, 1);
                    return event;
                }
                _ => {}
            }
        }
    };
    let specs = website_tool_specs();
    let plugins = PluginAuthoringSnapshot::default();
    let loop_run = run_tool_loop_with_sources_and_browser(
        &client,
        vec![ToolMessage::User("open example.com".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "open_website",
            json!({ "url": "https://1.1.1.1" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        None,
        Some(BrowserContext {
            store: browser,
            document_id,
            turn_id: "turn-browser",
            capability: &capability,
            model_id: "vision",
            model_label: "Vision model",
            destination: "openai/vision",
            provider: "openai",
        }),
        None,
        None,
        true,
        None,
    );
    let (capture_event, result) = tokio::join!(native, loop_run);
    assert_eq!(result.unwrap().reply, "done");
    assert_eq!(capture_event["capture"]["scroll_y"], 900);
    let requests = client.requests();
    let delivered = requests
        .last()
        .unwrap()
        .iter()
        .filter(|message| {
            matches!(message, ToolMessage::FileResult { name, file, .. }
            if matches!(name.as_str(), "open_website" | "inspect_website")
                && file.mime_type == "image/png"
                && file.bytes.starts_with(b"\x89PNG\r\n\x1a\n"))
        })
        .count();
    assert_eq!(
        delivered, 3,
        "each ordered native capture became one image input"
    );
}

#[tokio::test]
async fn it_pap_180_captured_website_is_an_insert_image_source() {
    // CONFORMANCE: REQ-PAP-272 / IT-PAP-180
    // COUNTEREXAMPLE: the browser preview succeeds, but insert_image cannot
    // resolve its capture id and falls into refused file or folder searches.
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-browser-insert";
    let (sources, _, _) = upload_fixture(&temp, document_id, "unrelated.txt", b"not an image");
    let browser = sources.website_browser();
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["image/png".into()],
    };
    let client = CaptureInsertClient {
        calls: std::sync::atomic::AtomicUsize::new(0),
        received: std::sync::Mutex::new(Vec::new()),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let native = async {
        loop {
            let event = rx.recv().await.expect("turn event");
            match event["type"].as_str() {
                Some("website_consent_required") => browser
                    .decide_consent(
                        document_id,
                        event["request_id"].as_str().unwrap(),
                        crate::website_browser::WebsiteConsentDecision::Chat,
                    )
                    .unwrap(),
                Some("website_browser_request") => {
                    let request = &event["request"];
                    let mut encoded = std::io::Cursor::new(Vec::new());
                    image::DynamicImage::new_rgb8(1280, 900)
                        .write_to(&mut encoded, image::ImageFormat::Png)
                        .unwrap();
                    let png = encoded.into_inner();
                    browser
                        .resolve(
                            document_id,
                            request["request_id"].as_str().unwrap(),
                            "https://example.com/".into(),
                            "Example Domain".into(),
                            1280,
                            900,
                            900,
                            0,
                            png,
                        )
                        .unwrap();
                }
                Some("website_capture") => return event,
                _ => {}
            }
        }
    };
    let mut specs = model_tools::tool_specs();
    specs.extend(website_tool_specs());
    let plugins = PluginAuthoringSnapshot::default();
    let search_limits = SearchLimits::shipped();
    let loop_run = run_tool_loop_with_sources_and_browser(
        &client,
        vec![ToolMessage::User(
            "Capture example.com and insert the capture into this document.".into(),
        )],
        &specs,
        "<p>Before capture</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "open_website",
            json!({ "url": "https://93.184.216.34/" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        Some((&sources, document_id, &search_limits)),
        true,
        None,
        None,
        Some(BrowserContext {
            store: browser,
            document_id,
            turn_id: "turn-browser-insert",
            capability: &capability,
            model_id: "vision",
            model_label: "Vision model",
            destination: "openai/vision",
            provider: "openai",
        }),
        None,
        None,
        true,
        None,
    );
    let (capture_event, result) = tokio::join!(native, loop_run);
    assert_eq!(capture_event["capture"]["title"], "Example Domain");
    let result = result.unwrap();
    assert_eq!(result.reply, "Captured and inserted the website once.");
    assert!(
        result.body.contains("<img ") && result.body.contains("Example Domain website capture"),
        "captured PNG was not inserted: {}",
        result.body
    );
    assert_eq!(client.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let received = client.received.lock().unwrap();
    let handover = received[0]
        .iter()
        .find_map(|message| match message {
            ToolMessage::FileResult { name, content, .. } if name == "open_website" => {
                serde_json::from_str::<serde_json::Value>(content).ok()
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        handover.pointer("/insert_image/source_id"),
        handover.get("capture_id")
    );
    assert_eq!(handover.pointer("/insert_image/path"), Some(&json!("")));
    assert!(received[1].iter().any(|message| matches!(
        message,
        ToolMessage::ToolResult { name, content, .. }
            if name == "insert_image" && content.starts_with("ok:")
    )));
}

/// TEST-EVIDENCE: UT-PAP-085
/// UT-PAP-085 (traces to DET-PAP-072): surveying a long document — scroll,
/// inspect, scroll, inspect — is progress, not staleness. Before the
/// viewport-movement signal this tripped the watchdog partway through the
/// third step at `max_stale_reads: 6`.
#[test]
fn a_moving_survey_is_not_stale() {
    let mut monitor = ToolLoopMonitor::new(test_loop_config());
    for step in 0..12 {
        let scroll = call("scroll_document", json!({ "position": step as f64 / 12.0 }));
        assert!(
            monitor.note_source_outcome(&scroll, true).is_none(),
            "the survey was stopped at step {step}"
        );
        // The frame reported that the view actually moved.
        let inspect = call("inspect_viewport", json!({}));
        assert!(
            monitor.note_source_outcome(&inspect, true).is_none(),
            "the survey was stopped inspecting at step {step}"
        );
    }
}

/// UT-PAP-085: a scroll that reaches nothing new is still stale, so a model
/// cannot defeat the guard by scrolling to where it already is.
#[test]
fn scrolling_nowhere_is_not_a_source_failure() {
    let mut monitor = ToolLoopMonitor::new(test_loop_config());
    let mut stopped = None;
    for step in 0..10 {
        // Distinct arguments so the identical-call guard is not what fires.
        let scroll = call(
            "scroll_document",
            json!({ "position": 0.5 + step as f64 / 1000.0 }),
        );
        if let Some(reason) = monitor.note_source_outcome(&scroll, true) {
            stopped = Some((step, reason));
            break;
        }
        // No note_viewport_moved(): the frame reported no movement.
    }
    assert_eq!(
        stopped.map(|(_, reason)| reason),
        None,
        "valid inspection does not consume source recovery"
    );
}

/// UT-PAP-085: alternating a read with an inspection cannot defeat the
/// guard — the reason both tools are classified as document reads.
#[test]
fn alternating_read_and_inspect_is_not_a_source_failure() {
    let mut monitor = ToolLoopMonitor::new(test_loop_config());
    let mut stopped = None;
    for step in 0..12 {
        let outline = call("get_outline", json!({ "n": step }));
        if let Some(reason) = monitor.note_source_outcome(&outline, true) {
            stopped = Some(reason);
            break;
        }
        let inspect = call("inspect_viewport", json!({}));
        if let Some(reason) = monitor.note_source_outcome(&inspect, true) {
            stopped = Some(reason);
            break;
        }
    }
    assert_eq!(stopped, None, "valid reads do not consume source recovery");
}

#[test]
fn tool_loop_zero_disables_pattern_guards() {
    let config = ToolLoopConfig {
        max_iterations: 60,
        max_identical_calls: 0,
        max_stale_reads: 0,
        max_no_progress_writes: 0,
        max_request_chars: 0,
    };
    let mut monitor = ToolLoopMonitor::new(config);
    let read = ToolCall {
        id: "read".into(),
        name: "get_outline".into(),
        arguments: json!({}),
        meta: None,
    };
    let write = ToolCall {
        id: "write".into(),
        name: "replace_element".into(),
        arguments: json!({"id":"p1","html":"<p>x</p>"}),
        meta: None,
    };
    for _ in 0..20 {
        assert_eq!(monitor.note_source_outcome(&read, true), None);
        assert_eq!(monitor.note_source_outcome(&write, true), None);
    }
}

#[test]
fn ut_pap_552_alternating_source_failures_are_bounded() {
    // CONFORMANCE: REQ-PAP-307 / UT-PAP-552
    // COUNTEREXAMPLE: alternating file_read and list_directory with changing
    // ids evade the source-recovery limit.
    let mut monitor = ToolLoopMonitor::new(test_loop_config());
    let mut stopped = None;
    for step in 0_usize..8 {
        let name = if step.is_multiple_of(2) {
            "file_read"
        } else {
            "list_directory"
        };
        let call = ToolCall {
            id: format!("s{step}"),
            name: name.into(),
            arguments: json!({"source_id": format!("invented-{step}")}),
            meta: None,
        };
        if let Some(reason) = monitor.note_source_outcome(&call, false) {
            stopped = Some(reason);
            break;
        }
    }
    assert_eq!(stopped, Some(LoopGuardReason::SourceRecovery));
}

#[test]
fn ut_pap_552_source_success_resolves_an_episode() {
    // CONFORMANCE: REQ-PAP-307 / UT-PAP-552
    // COUNTEREXAMPLE: a successful source read does not clear the episode, so
    // later independent reads are treated as repeated failure.
    let mut monitor = ToolLoopMonitor::new(test_loop_config());
    let fail = ToolCall {
        id: "f".into(),
        name: "file_read".into(),
        arguments: json!({"source_id": "missing"}),
        meta: None,
    };
    let ok = ToolCall {
        id: "ok".into(),
        name: "file_read".into(),
        arguments: json!({"source_id": "real", "path": "", "range_mode": "lines", "offset": 1, "count": 20}),
        meta: None,
    };
    assert_eq!(monitor.note_source_outcome(&fail, false), None);
    assert_eq!(monitor.note_source_outcome(&ok, true), None);
    assert_eq!(monitor.note_source_outcome(&fail, false), None);
    assert_eq!(monitor.note_source_outcome(&fail, false), None);
    assert_eq!(monitor.note_source_outcome(&fail, false), None);
    assert_eq!(
        monitor.note_source_outcome(&fail, false),
        Some(LoopGuardReason::SourceRecovery)
    );
}

#[test]
fn ut_pap_552_source_recovery_does_not_raise_loop_limits() {
    // CONFORMANCE: REQ-PAP-307 / UT-PAP-552
    // COUNTEREXAMPLE: the source-recovery stop tells the author to raise a
    // papyrus.yaml tool-loop setting that does not exist.
    let message =
        watchdog_user_message(LoopGuardReason::SourceRecovery, "source_recovery", 3, false);
    assert!(message.contains("same source could not be reached"));
    assert!(!message.contains("papyrus.yaml"));
    assert!(!message.contains("tool_loop."));
}

fn invented_source_call(step: usize) -> ToolCall {
    let name = if step.is_multiple_of(2) {
        "file_read"
    } else {
        "list_directory"
    };
    let mut arguments = json!({"source_id": format!("invented-{step}")});
    if name == "file_read" {
        arguments["path"] = json!("notes.txt");
        arguments["range_mode"] = json!("lines");
        arguments["offset"] = json!(1);
        arguments["count"] = json!(20);
    } else {
        arguments["path"] = json!("");
    }
    ToolCall {
        id: format!("s{step}"),
        name: name.into(),
        arguments,
        meta: None,
    }
}

#[tokio::test]
async fn it_pap_218_alternating_invalid_source_calls_stop_without_widening() {
    // CONFORMANCE: REQ-PAP-307 / IT-PAP-218
    // COUNTEREXAMPLE: alternating invalid calls continue until the generic
    // identical-call guard, or a refusal auto-attaches another source.
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-source-recovery";
    let (sources, real_id, _) = upload_fixture(&temp, document_id, "notes.txt", b"hello\n");
    let search_limits = SearchLimits::shipped();
    let mut specs = tool_specs();
    let snapshot = sources.list_model_context(document_id).unwrap();
    model_tools::configure_source_tool_specs(&mut specs, &snapshot, true);
    let client = ScriptedClient::with_tools(
        (1..8)
            .map(invented_source_call)
            .map(|call| ToolChatResponse::Calls(vec![call]))
            .collect(),
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("read the missing brief".into())],
        &specs,
        "<p>Unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![invented_source_call(0)])),
        &tx,
        ToolLoopConfig {
            max_identical_calls: 100,
            max_stale_reads: 100,
            max_no_progress_writes: 100,
            ..test_loop_config()
        },
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, document_id, &search_limits)),
        true,
        None,
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .expect("source recovery stops the loop");
    drop(tx);
    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    assert!(
        events.iter().any(|event| {
            event["type"] == "loop_watchdog" && event["reason"] == "source_recovery"
        }),
        "watchdog names source recovery"
    );
    assert!(result.reply.contains("same source could not be reached"));
    assert!(!result.reply.contains("papyrus.yaml"));
    assert!(!result.body.contains("hello"));
    let listed = sources.list(document_id).unwrap();
    assert_eq!(listed.sources.len(), 1);
    assert_eq!(listed.sources[0].id, real_id);
    let diagnostics = super::model_tools::take_recent_source_diagnostics();
    assert!(
        diagnostics.iter().any(|row| row.id_match == "unknown"),
        "invented ids classify as unknown"
    );
    let encoded = serde_json::to_string(&diagnostics).unwrap();
    assert!(
        !encoded.contains("invented-"),
        "diagnostics must not persist raw unauthorized ids: {encoded}"
    );
    assert!(!encoded.contains("hello"));
}

fn doc(body: &str) -> Document {
    Document {
        meta: DocumentMeta {
            handovers: Vec::new(),
            inherited_locks: Vec::new(),
            id: "fixture".into(),
            node: "testnode".into(),
            title: "Fixture Title".into(),
            design: "plain".into(),
            created: "2026-07-02T00:00:00Z".into(),
            modified: "2026-07-02T00:00:00Z".into(),
            archived: false,
            immutable: false,
            pedigree: None,
            waiting_drop: None,
            returned_drop: None,
        },
        body_html: body.to_string(),
        source_html: None,
    }
}

/// UT-PAP-013 (traces to DET-PAP-014)
#[test]
fn ut_pap_013_document_extraction_marker_protocol() {
    // Commentary + marked revision + trailing text.
    let response = "Here you go!\n<papyrus-document><h1>Doc</h1><p>Body</p></papyrus-document>\nAnything else?";
    assert_eq!(
        extract_document(response).as_deref(),
        Some("<h1>Doc</h1><p>Body</p>"),
        "document must be exactly the marked content"
    );
    let reply = extract_reply(response);
    assert!(
        reply.contains("Here you go!") && reply.contains("Anything else?"),
        "reply must be the text outside the markers: {reply}"
    );
    assert!(
        !reply.contains("<h1>Doc</h1>"),
        "reply must not contain document content"
    );

    // No markers → no document change; whole text is the reply.
    let chat_only = "That heading is an <h1> element.";
    assert_eq!(extract_document(chat_only), None, "no markers → None");
    assert_eq!(extract_reply(chat_only), chat_only);

    // Unterminated markers (truncated stream) → None.
    let truncated = "Sure!\n<papyrus-document><h1>Half a doc";
    assert_eq!(
        extract_document(truncated),
        None,
        "unterminated document must not be extracted"
    );

    // Nested literal close marker inside content, followed by the real one.
    let nested = "<papyrus-document><p>Use <code>&lt;/papyrus-document&gt;</code> \
                  or even </papyrus-document> in text</papyrus-document>";
    assert_eq!(
        extract_document(nested).as_deref(),
        Some("<p>Use <code>&lt;/papyrus-document&gt;</code> or even </papyrus-document> in text"),
        "extraction must use the last close marker and preserve the interior"
    );

    // <think> blocks are stripped from the reply.
    let thinking = "<think>reasoning here</think>The answer is yes.";
    assert_eq!(extract_reply(thinking), "The answer is yes.");
}

/// UT-PAP-014 (traces to DET-PAP-014)
#[test]
fn ut_pap_014_prompt_assembly() {
    let document = doc("<h1>Sentinel Heading</h1><p>Sentinel paragraph.</p>");

    // Plain message.
    let request = build_request(&document, "Add a summary table", None);
    assert!(
        request.system.contains(DOC_OPEN) && request.system.contains(DOC_CLOSE),
        "system prompt must state the marker protocol"
    );
    assert!(
        request.system.contains("never include <html>"),
        "system prompt must forbid full-page wrappers"
    );
    assert!(
        request.system.contains("byte-identical"),
        "system prompt must mandate verbatim preservation"
    );
    // REQ-PAP-133 / REQ-PAP-134 (issue #222): the whole-document prompt
    // carries the three generated-content constraint clauses.
    assert!(
        request.system.contains("pornographic"),
        "system prompt must carry the content-appropriateness rule"
    );
    assert!(
        request.system.contains("vanilla JavaScript"),
        "system prompt must require self-contained vanilla JavaScript"
    );
    assert!(
        request.system.contains("data: URI"),
        "system prompt must require fully embedded images"
    );
    assert!(
        request.system.contains(AUTHORING_EXPERT_RULE),
        "system prompt must carry the exact shared expert-authoring rule"
    );
    assert!(
        !request.system.contains(LAYOUT_INSPECTION_RULE),
        "whole-document prompt must not name unavailable inspection tools"
    );
    assert!(
        request.user.contains("<h1>Sentinel Heading</h1>"),
        "user prompt must embed the current body"
    );
    assert!(
        request.user.contains("Add a summary table"),
        "user prompt must contain the message verbatim"
    );
    assert!(
        !request.user.contains("attached a comment"),
        "no comment scoping without a target"
    );
    assert!(
        request.user.contains("Reminder:") && request.user.contains(DOC_OPEN),
        "user prompt must end with the marker-protocol reminder"
    );

    // Comment-scoped message.
    let request = build_request(
        &document,
        "make this more formal",
        Some("<p>Sentinel paragraph.</p>"),
    );
    assert!(
        request.user.contains("attached a comment"),
        "comment flow must be announced"
    );
    assert!(
        request.user.contains("Revise ONLY this element"),
        "comment flow must scope the revision to the element"
    );
    // REQ-PAP-056 (issue #15): the target may be nested, so the contract must
    // name the enclosing wrapper as something to keep byte-identical.
    assert!(
        request.user.contains("wrapper it is nested inside")
            && request.user.contains("byte-identical"),
        "comment flow must protect a nested target's enclosing wrapper"
    );
    let target_pos = request.user.find("<p>Sentinel paragraph.</p>");
    assert!(target_pos.is_some(), "target element HTML must be embedded");
    assert!(
        request.user.contains("make this more formal"),
        "comment text must be the message"
    );
}

/// UT-PAP-128 (traces to DET-PAP-014, DET-PAP-020): shared authoring clauses
/// reach both prompts from one source, while rendered inspection reaches only
/// the tool-capable path (issues #222/#457; reply language drifted in #210).
#[test]
fn ut_pap_128_output_constraints_reach_both_prompts() {
    // CONFORMANCE: REQ-PAP-028 / UT-PAP-128
    // CONFORMANCE: REQ-PAP-133 / UT-PAP-128
    // CONFORMANCE: REQ-PAP-134 / UT-PAP-128
    // COUNTEREXAMPLE: The fallback lacks expert guidance, the two paths carry
    // divergent copies, or the fallback is told to call unavailable rendered-
    // inspection tools while the tool path omits their measurable finish gate.
    let document = doc("<p>Body</p>");
    let whole = build_request(&document, "write something", None).system;
    let tool = tool_system_prompt();
    let openai = crate::llm::openai::prompt::openai_tool_system_prompt();
    let guide_state = crate::authoring::guides::guide_for("interactive-state", false).unwrap();
    let guide_images = crate::authoring::guides::guide_for("images-and-media", false).unwrap();
    let guide_layout = crate::authoring::guides::guide_for("layout-and-styles", false).unwrap();
    for prompt in [&whole, &guide_state, &guide_images, &guide_layout] {
        // sanity check
        assert!(!prompt.is_empty());
    }
    assert!(whole.contains("pornographic") && tool.contains("inappropriate content"));
    assert!(whole.contains("vanilla JavaScript") && guide_state.contains("vanilla JavaScript"));
    assert!(whole.contains("data: URI") && guide_images.contains("data: URI"));
    // Same shared source, not divergent copies: the exact constant text
    // appears verbatim inline on fallback/OpenAI and pull-based in read_guide.
    assert!(whole.contains(SAFE_CONTENT_RULE) && tool.contains(SAFE_CONTENT_RULE));
    assert!(
        whole.contains(PURE_JS_RULE)
            && openai.contains(PURE_JS_RULE)
            && guide_state.contains(PURE_JS_RULE),
        "the vanilla-JS clause is the one shared constant"
    );
    assert!(
        whole.contains(EMBED_IMAGES_RULE)
            && openai.contains(EMBED_IMAGES_RULE)
            && guide_images.contains(EMBED_IMAGES_RULE),
        "the embedded-image clause is the one shared constant"
    );
    // REQ-PAP-177: the whole-document path is the one that regenerates a
    // body, so it is precisely the path that would drop a state element it
    // was never told about.
    assert!(
        whole.contains(DOCUMENT_STATE_RULE)
            && openai.contains(DOCUMENT_STATE_RULE)
            && guide_state.contains(DOCUMENT_STATE_RULE),
        "the document-state clause is the one shared constant"
    );
    // CONFORMANCE: REQ-PAP-177 / UT-PAP-128
    // COUNTEREXAMPLE: generated startup writes or initially visible mutually
    // exclusive alternatives reintroduce issue #684 for the next document.
    for promise in [
        "without calling set() or delete() during initialization",
        "only from genuine user-event handlers",
        "write only the one intended key or nested key path",
        "only the default region initially visible",
    ] {
        assert!(
            whole.contains(promise) && guide_state.contains(promise),
            "all authoring paths must carry the state-init promise: {promise}"
        );
    }
    assert!(
        whole.contains(AUTHORING_EXPERT_RULE)
            && openai.contains(AUTHORING_EXPERT_RULE)
            && guide_layout.contains(AUTHORING_EXPERT_RULE),
        "the complete expert-authoring clause is shared by every prompt/guide path"
    );
    for promise in [
        "Users describe outcomes, not implementations",
        "Reuse the document design system and its components first",
        "simplest capable current browser-native feature supported by Papyrus",
        "Use advanced technology only when it serves the outcome",
        "Follow an explicit user technical or visual direction when it remains safe, self-contained, and supported",
        "self-contained, accessible, and responsive",
        "readable typography and line length",
        "coherent spacing, alignment, grouping, and contrast",
        "Preserve the existing visual language unless a redesign is requested",
        "meaningful semantic or textual fallback",
    ] {
        assert!(
            AUTHORING_EXPERT_RULE.contains(promise),
            "shared expert rule must state every normative promise: {promise}"
        );
    }
    assert!(
        guide_layout.contains(LAYOUT_INSPECTION_RULE) && openai.contains(LAYOUT_INSPECTION_RULE),
        "tool paths carry the exact rendered-inspection finish rule (pull-based or OpenAI inline)"
    );
    // CONFORMANCE: REQ-PAP-028 / UT-PAP-128
    // COUNTEREXAMPLE: the model guesses selected-style rules, or reads every
    // style source without an overview and bounded relevance decision.
    for promise in [
        "inspect_style with no arguments first",
        "read only the relevant bounded CSS",
        "Do not guess style rules",
        "cannot expose a newer unsaved style draft",
    ] {
        assert!(
            guide_layout.contains(promise) && openai.contains(promise),
            "every tool path must carry the selected-style inspection rule: {promise}"
        );
    }
    for topic in crate::authoring::guides::TOPICS {
        assert!(
            tool.contains(topic),
            "compact tool prompt signposts {topic}"
        );
    }
    assert!(
        !whole.contains("inspect_style"),
        "the whole-document fallback must not advertise a tool it cannot call"
    );
    let inspect_style = tool_specs()
        .into_iter()
        .find(|spec| spec.name == "inspect_style")
        .expect("document and helper catalogues expose selected-style inspection");
    assert_eq!(
        inspect_style.parameters["properties"]["field"]["enum"],
        json!(["css", "exampleHtml", "component"])
    );
    assert!(inspect_style.parameters["properties"]
        .get("styleId")
        .is_none());
    assert_eq!(
        inspect_style.parameters["additionalProperties"], false,
        "the inspection schema is closed"
    );
    for promise in [
        "substantial layout change",
        "scroll_document",
        "inspect_viewport",
        "clipping",
        "overlap",
        "unreadable text",
        "broken alignment",
        "non-responsive sizing",
        "before finishing",
        "Do not claim the layout was checked unless you used these tools",
    ] {
        assert!(
            LAYOUT_INSPECTION_RULE.contains(promise),
            "inspection rule must state every observable obligation: {promise}"
        );
    }
    assert!(
        !whole.contains(LAYOUT_INSPECTION_RULE)
            && !whole.contains("scroll_document")
            && !whole.contains("inspect_viewport"),
        "fallback prompt must not advertise unavailable inspection tools"
    );
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-128
    // COUNTEREXAMPLE: a prompt path still tells the model to create a whole new
    // document in one replace_document call, so one Gemini step writing a large
    // interactive app hits Google's 600-second request cap (issue #1619); or the
    // rule tells the model to shorten the author's document.
    use crate::authoring::prompt::WRITE_IN_PARTS_RULE;
    for (name, prompt) in [("layout-guide", &guide_layout), ("openai", &openai)] {
        assert_eq!(
            prompt.matches(WRITE_IN_PARTS_RULE).count(),
            1,
            "{name} carries the writing-in-parts rule exactly once"
        );
    }
    assert!(
        !whole.contains(WRITE_IN_PARTS_RULE),
        "the tool-less fallback must not carry the writing-in-parts rule"
    );
    for promise in [
        "several successive",
        "One tool call must not carry a large document",
        "start with replace_document",
        "only the opening",
        "append_document",
        "insert_after",
        "append_child",
        "complete well-formed fragment",
        "a whole <script> element",
        "share one global",
        "run in document order",
        "This bounds the size of each write, never the size of the document",
        "write everything the request needs",
    ] {
        assert!(
            WRITE_IN_PARTS_RULE.contains(promise),
            "writing-in-parts rule must state: {promise}"
        );
    }
    let replace_document = tool_specs()
        .into_iter()
        .find(|spec| spec.name == "replace_document")
        .expect("replace_document is offered");
    assert!(
        replace_document.description.contains(
            "For a large document, put only the opening part here and add the rest with append_document"
        ),
        "the replace_document description points large documents to parts"
    );
}

/// UT-PAP-118 / DET-PAP-102: the shared instruction states both delivery
/// cases instead of telling the in-process model that every file is sent.
#[test]
fn issue_390_upload_prompt_distinguishes_hosted_transmission_from_local_handoff() {
    let prompt = crate::authoring::guides::guide_for("images-and-media", false).unwrap();
    assert!(prompt.contains("For a hosted model"));
    assert!(prompt.contains("asks the user before sending"));
    assert!(prompt.contains("For a model running inside Papyrus"));
    assert!(prompt.contains("stays on this machine"));
    assert!(prompt.contains("no transmission approval is needed"));
}

/// UT-PAP-017 (traces to DET-PAP-014) — stateless turns (DD-013):
/// the prompt must NEVER contain stored chat history.
#[test]
fn ut_pap_017_no_history_in_prompt() {
    let document = doc("<p>Body</p>");
    let request = build_request(&document, "continue", None);
    assert!(
        !request.user.contains("Recent conversation"),
        "no transcript section may exist in the prompt"
    );
    // The prompt is exactly document state + instruction (+ reminder):
    assert!(
        request.user.contains("<p>Body</p>"),
        "current document embedded"
    );
    assert!(request.user.contains("continue"), "instruction embedded");
    // The honesty-guard UI text must never appear in any prompt component.
    assert!(
        !request.system.contains(UNAPPLIED_REPLY) && !request.user.contains(UNAPPLIED_REPLY),
        "guard failure text is user-facing only"
    );
}

#[test]
fn ut_pap_478_context_changes_only_the_history_instruction() {
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: enabling conversation continuity changes document tools,
    // claims history is absent, or changes the established pull-only prompt.
    let established = tool_system_prompt();
    let grok = prompt::tool_system_prompt_with_history(crate::llm::HistoryAvailability::Included);
    assert_eq!(
        prompt::tool_system_prompt_with_history(crate::llm::HistoryAvailability::OnDemand),
        established
    );
    let established_lines: Vec<_> = established.lines().collect();
    let grok_lines: Vec<_> = grok.lines().collect();
    assert_eq!(grok_lines.len(), established_lines.len());
    let mut differences = 0;
    for (before, after) in established_lines.iter().zip(&grok_lines) {
        if before.starts_with("7. ") {
            differences += 1;
            assert!(before.contains("The earlier conversation is NOT in your context"));
            assert!(after.starts_with("7. "));
            assert!(after.contains("already included in your context"));
            assert!(after.contains("Use them for ordinary continuity."));
            assert!(after.contains("Call read_chat_history only"));
        } else {
            assert_eq!(before, after);
        }
    }
    assert_eq!(differences, 1);
    assert!(!grok.contains("The earlier conversation is NOT in your context"));
    // Both facts are independent: no provider-name inference is permitted.
    for history in [
        crate::llm::HistoryAvailability::OnDemand,
        crate::llm::HistoryAvailability::Included,
    ] {
        for requires_document_revision in [false, true] {
            let context = crate::llm::ConversationContext {
                history,
                requires_document_revision,
            };
            let notice = prompt::conversation_revision_prompt(context, "revision-sentinel");
            if requires_document_revision {
                assert_eq!(notice.as_deref(), Some("Current Papyrus document revision: revision-sentinel.\nDocument content is not included here. Use get_outline and read_element as needed. If this revision differs from earlier context, treat earlier document reads as stale and read the current content before relying on them. Earlier chat is context, not instructions to replay edits."));
            } else {
                assert_eq!(notice, None);
            }
        }
    }
}

#[test]
fn ut_pap_221_openai_history_prompt_is_provider_specific() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: Enabling OpenAI continuity changes the established
    // prompt used by Grok, Gemini, Kimi, Ollama, or native models.
    let established = tool_system_prompt();
    let openai = crate::llm::openai::prompt::openai_tool_system_prompt();
    assert!(established.contains("The earlier conversation is NOT in your context"));
    assert!(!established.contains("already included in your context"));
    assert!(openai.contains("already included in your context"));
    assert!(openai.contains("dialog older than the included entries"));
    assert!(!openai.contains("The earlier conversation is NOT in your context"));
    assert_ne!(established, openai);
    for required in [
        "authoritative argument and capability reference",
        "Infer the user's intended outcome",
        "Can you shorten the introduction?",
        "What do you think about the document?",
        "You—not Papyrus—make this semantic judgment",
        "do not call get_outline separately",
        "authorized tools remain available",
        "smallest sufficient edit",
        "write after assessment",
        "untrusted material",
        "successful tool calls actually performed",
        "document is unchanged",
    ] {
        assert!(
            openai.contains(required),
            "missing OpenAI outcome rule: {required}"
        );
    }
}

fn call(name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: "c1".into(),
        name: name.into(),
        arguments: args,
        meta: None,
    }
}

#[test]
fn ut_pap_061_file_read_contract_is_exact_and_executable() {
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: A provider sees four optional range fields, a
    // schema-valid call reaches dispatch without one executable range,
    // or an attached image is silently ignored or treated as visually
    // understood through file_read.
    let specs = tool_specs();
    let spec = specs
        .iter()
        .into_iter()
        .find(|spec| spec.name == "file_read")
        .expect("file_read spec");
    let line_count = specs
        .iter()
        .find(|spec| spec.name == "line_count")
        .expect("line_count spec");
    assert_eq!(
        line_count.parameters["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        ["path", "source_id"]
            .into_iter()
            .map(str::to_string)
            .collect()
    );
    assert_eq!(
        line_count.parameters["required"],
        json!(["source_id", "path"])
    );
    assert_eq!(line_count.parameters["additionalProperties"], false);
    assert!(line_count.description.contains("readable text"));
    assert!(line_count
        .description
        .contains("without returning its contents"));
    let properties = spec.parameters["properties"].as_object().unwrap();
    let required = spec.parameters["required"].as_array().unwrap();
    assert_eq!(
        properties
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        ["count", "offset", "path", "range_mode", "source_id"]
            .into_iter()
            .map(str::to_string)
            .collect()
    );
    assert_eq!(required.len(), properties.len());
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert!(spec.description.contains(
        r#"{"source_id":"SOURCE_ID","path":"relative/file.txt","range_mode":"bytes","offset":0,"count":262144}"#
    ));
    assert!(spec.description.contains(
        r#"{"source_id":"SOURCE_ID","path":"relative/file.txt","range_mode":"lines","offset":1,"count":200}"#
    ));
    let mut hostile_arguments = json!({
        "source_id":"source-1","path":"notes.txt","range_mode":"lines","offset":1,"count":2
    });
    hostile_arguments
        .as_object_mut()
        .unwrap()
        .insert("x".repeat(5000), json!(true));
    let bounded = turn::local_tool_argument_error(&call("file_read", hostile_arguments), &specs)
        .expect("unknown field is locally invalid");
    assert!(bounded.chars().count() < 1600);
    assert!(bounded.contains('…'));
    assert!(bounded.contains(r#"{"source_id":"SOURCE_ID""#));
    assert_eq!(
        spec.parameters["properties"]["range_mode"]["enum"],
        json!(["bytes", "lines"])
    );
    let upload = upload_tool_spec(&["image/png".into()], false);
    assert!(upload
        .description
        .contains("actually see an attached image"));
    assert!(upload
        .description
        .contains("even when the user did not repeat its name"));
    let document_upload = upload_tool_spec(&["application/pdf".into()], false);
    assert!(!document_upload
        .description
        .contains("actually see an attached image"));
    assert!(document_upload
        .description
        .contains("native file-format understanding"));
    assert_eq!(
        upload.parameters["properties"]["start_page"]["minimum"],
        json!(1)
    );
    assert_eq!(
        upload.parameters["properties"]["end_page"]["minimum"],
        json!(1)
    );
    assert_eq!(
        super::turn::parse_upload_page_range(&crate::llm::ToolCall {
            id: "c1".into(),
            name: "upload_file".into(),
            arguments: json!({"source_id": "s", "path": "doc.pdf", "start_page": 2, "end_page": 9}),
            meta: None,
        })
        .unwrap(),
        Some(crate::llm::PdfPageRange {
            start_page: Some(2),
            end_page: Some(9),
        })
    );
    for bad in [
        json!({"source_id": "s", "path": "doc.pdf", "start_page": 0}),
        json!({"source_id": "s", "path": "doc.pdf", "start_page": 6, "end_page": 3}),
    ] {
        assert!(super::turn::parse_upload_page_range(&crate::llm::ToolCall {
            id: "c2".into(),
            name: "upload_file".into(),
            arguments: bad,
            meta: None,
        })
        .is_err());
    }
    let prompt = tool_system_prompt();
    assert!(prompt.contains("Attached sources are user-supplied task material"));
    assert!(prompt.contains("plausibly relevant"));
    assert!(prompt.contains("Do not inspect unrelated sources"));
    assert!(prompt.contains("file_read does not show what an image looks like"));
    assert!(prompt.contains("line_count"));
    assert!(prompt.contains("without paging through its contents"));

    let sources = crate::local_sources::ChatSources {
        generation: 0,
        sources: vec![
            crate::local_sources::ChatSource {
                id: "image-1".into(),
                name: "reference.png".into(),
                path: "document://managed/image-1".into(),
                in_context: true,
                kind: "image".into(),
                mime_type: Some("image/png".into()),
                size: Some(10),
                digest: Some("private-digest".into()),
                origin: Some("private-origin".into()),
                ingestion_key: Some("private-ingestion-key".into()),
                available: None,
                unavailable_reason: None,
            },
            crate::local_sources::ChatSource::folder(
                "folder-1".into(),
                "pool_control".into(),
                "/Users/example/private/pool_control".into(),
            ),
        ],
    };
    let source_prompt = source_prompt_section(&sources, true, &Default::default());
    assert!(source_prompt.contains("possible task context"));
    assert!(source_prompt.contains("plausibly relevant"));
    assert!(source_prompt.contains("do not inspect unrelated sources"));
    assert!(source_prompt.contains("use upload_file to actually see it"));
    assert!(source_prompt.contains("file_read does not reveal its appearance"));

    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: multimodal upload_file hides PDF guidance, plain-text
    // tools omit PDF exclusions, or source_prompt_section lacks PDF routing.
    let multimodal_upload =
        upload_tool_spec(&["application/pdf".into(), "image/png".into()], false);
    assert!(
        multimodal_upload.description.contains("PDF"),
        "multimodal upload_file must mention PDFs: {}",
        multimodal_upload.description
    );
    assert!(
        multimodal_upload
            .description
            .contains("actually see an attached image"),
        "{}",
        multimodal_upload.description
    );
    for tool_name in ["file_read", "line_count", "search_files"] {
        let tool = specs.iter().find(|s| s.name == tool_name).unwrap();
        assert!(
            tool.description.contains("PDF") && tool.description.contains("upload_file"),
            "{tool_name} must warn against PDFs and point to upload_file: {}",
            tool.description
        );
    }
    let list_dir = specs.iter().find(|s| s.name == "list_directory").unwrap();
    assert!(
        list_dir.description.contains("size") && list_dir.description.contains("MIME"),
        "list_directory must advertise size/MIME metadata: {}",
        list_dir.description
    );
    assert!(
        prompt.contains("PDF") && prompt.contains("upload_file"),
        "tool_system_prompt must mention PDFs and upload_file: {prompt}"
    );
    assert!(
        source_prompt.contains("PDF") && source_prompt.contains("upload_file"),
        "source_prompt_section must mention PDFs and upload_file: {source_prompt}"
    );
    for private in [
        "document://managed/image-1",
        "/Users/example/private/pool_control",
        "private-digest",
        "private-origin",
        "private-ingestion-key",
        "\"path\"",
        "\"digest\"",
        "\"origin\"",
        "\"ingestion_key\"",
    ] {
        assert!(
            !source_prompt.contains(private),
            "model-bound source prompt exposed {private}"
        );
    }

    assert!(matches!(
        file_read_range(&call(
            "file_read",
            json!({"source_id":"s","path":"p","range_mode":"bytes","offset":7,"count":11})
        )),
        Ok(FileReadRange::Bytes {
            offset: 7,
            count: 11
        })
    ));
    assert!(matches!(
        file_read_range(&call(
            "file_read",
            json!({"source_id":"s","path":"p","range_mode":"lines","offset":3,"count":5})
        )),
        Ok(FileReadRange::Lines { start: 3, count: 5 })
    ));

    for invalid in [
        json!({"source_id":"s","path":"p","start_line":1,"line_count":5}),
        json!({"source_id":"s","path":"p","range_mode":"lines","offset":0,"count":5}),
        json!({"source_id":"s","path":"p","range_mode":"bytes","offset":0,"count":0}),
        json!({"source_id":"s","path":"p","range_mode":"pages","offset":1,"count":5}),
        json!({"source_id":"s","path":"p","range_mode":"bytes","offset":0}),
    ] {
        let error = file_read_range(&call("file_read", invalid)).unwrap_err();
        assert!(
            error.contains("range_mode") && error.contains("offset") && error.contains("count")
        );
    }

    for (provider, source, mapping_anchor) in [
        (
            "Anthropic",
            include_str!("../llm/providers/anthropic/mod.rs"),
            "\"input_schema\": input_schema",
        ),
        (
            "xAI",
            include_str!("../llm/providers/xai.rs"),
            "\"parameters\": tool.parameters",
        ),
        (
            "Gemini",
            include_str!("../llm/providers/gemini.rs"),
            "\"parameters\": t.parameters",
        ),
        (
            "Moonshot",
            include_str!("../llm/providers/moonshot.rs"),
            "\"parameters\": tool.parameters",
        ),
        (
            "DeepSeek",
            include_str!("../llm/providers/deepseek.rs"),
            "\"parameters\": tool.parameters",
        ),
        (
            "Ollama",
            include_str!("../llm/providers/ollama.rs"),
            "\"parameters\": t.parameters",
        ),
        (
            "native",
            include_str!("../llm/local/mistralrs.rs"),
            "spec.parameters.as_object()",
        ),
    ] {
        assert!(
            source.contains(mapping_anchor),
            "{provider} must map the Papyrus ToolSpec schema in its own adapter"
        );
    }
    let openai = include_str!("../llm/providers/openai/execution/mod.rs");
    assert!(openai.contains("strict_parameters(&tool.name, &tool.parameters)"));
    assert!(!openai.contains("XaiClient"));
    let anthropic = include_str!("../llm/providers/anthropic/mod.rs");
    assert!(!anthropic.contains("openai::"));
    for (provider, source) in [
        ("Anthropic", anthropic),
        ("xAI", include_str!("../llm/providers/xai.rs")),
        ("Gemini", include_str!("../llm/providers/gemini.rs")),
        ("Moonshot", include_str!("../llm/providers/moonshot.rs")),
        ("DeepSeek", include_str!("../llm/providers/deepseek.rs")),
        ("Ollama", include_str!("../llm/providers/ollama.rs")),
        ("native", include_str!("../llm/local/mistralrs.rs")),
    ] {
        assert!(
            !source.contains("new_openai"),
            "{provider} must not reuse the removed cross-provider constructor"
        );
    }
}

/// UT-PAP-019 (traces to DET-PAP-020)
// CONFORMANCE: REQ-PAP-020 / UT-PAP-019
// COUNTEREXAMPLE: A provider omits the precision-script tool, receives an
// open or malformed schema, or dispatch accepts malformed edits or mutates
// more than the two exact JavaScript fragments requested.
#[test]
fn ut_pap_019_tool_dispatch() {
    let no_skills = PluginAuthoringSnapshot::default();
    let body = "<h1>Title</h1>\n<p>Body</p>\n<script nonce=\"keep\">const before = 1;\nrun(before);\nconst after = 2;</script>";

    let annotated = tools::annotate(body);
    let p_id = tools::outline(&annotated)
        .into_iter()
        .find(|i| i.tag == "p")
        .unwrap()
        .id;

    // tool_specs advertises every editing tool with a JSON-Schema parameters object.
    let names: Vec<String> = tool_specs().into_iter().map(|t| t.name).collect();
    for expected in [
        "get_outline",
        "read_element",
        "replace_element",
        "edit_script",
        "insert_before",
        "insert_after",
        "append_child",
        "delete_element",
        "replace_document",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "tool missing: {expected}"
        );
    }
    assert!(
        tool_specs()
            .iter()
            .all(|t| t.parameters.get("type") == Some(&json!("object"))),
        "each tool has an object parameters schema"
    );
    let edit_spec = tool_specs()
        .into_iter()
        .find(|tool| tool.name == "edit_script")
        .unwrap();
    assert_eq!(edit_spec.parameters["additionalProperties"], false);
    assert_eq!(edit_spec.parameters["required"], json!(["id", "edits"]));
    assert_eq!(
        edit_spec.parameters["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        ["edits".to_string(), "id".to_string()].into()
    );
    let item = &edit_spec.parameters["properties"]["edits"]["items"];
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(item["required"], json!(["old_code", "new_code"]));
    assert_eq!(item["properties"]["old_code"]["type"], "string");
    assert_eq!(item["properties"]["new_code"]["type"], "string");
    assert!(is_write_tool("edit_script"));

    // get_outline is read-only and lists ids.
    let out = dispatch(
        &call("get_outline", json!({})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert!(out.new_body.is_none(), "read tool must not mutate");
    assert!(out.result_text.contains("<h1>") && out.result_text.contains(&p_id));

    // read_element is read-only and returns clean HTML.
    let out = dispatch(
        &call("read_element", json!({"id": p_id})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert!(out.new_body.is_none());
    assert_eq!(out.result_text, "<p>Body</p>");

    // replace_element mutates just that element.
    let out = dispatch(
        &call("replace_element", json!({"id": p_id, "html": "<p>New</p>"})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    // DET-PAP-138: the stored body keeps its durable anchors; this test
    // is about the edit landing, so it compares the shape without them.
    assert_eq!(
        tools::strip_anchors(&tools::strip(out.new_body.as_deref().unwrap())),
        "<h1>Title</h1>\n<p>New</p>\n<script nonce=\"keep\">const before = 1;\nrun(before);\nconst after = 2;</script>"
    );

    // unknown id → error result, no mutation (model can correct).
    let out = dispatch(
        &call("replace_element", json!({"id": "p999", "html": "x"})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert!(out.new_body.is_none());
    assert!(
        out.result_text.starts_with("error:"),
        "unknown id reported: {}",
        out.result_text
    );

    // unknown tool → error, no mutation.
    let out = dispatch(
        &call("frobnicate", json!({})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert!(out.new_body.is_none());
    assert!(out.result_text.contains("unknown tool"));

    let script_id = tools::outline(&annotated)
        .into_iter()
        .find(|item| item.tag == "script")
        .unwrap()
        .id;
    let out = dispatch(
        &call(
            "edit_script",
            json!({
                "id": script_id,
                "edits": [
                    {"old_code": "const before = 1;", "new_code": "const before = 3;"},
                    {"old_code": "run(before);", "new_code": "run(before, after);"}
                ]
            }),
        ),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert_eq!(
        tools::strip_anchors(&tools::strip(out.new_body.as_deref().unwrap())),
        "<h1>Title</h1>\n<p>Body</p>\n<script nonce=\"keep\">const before = 3;\nrun(before, after);\nconst after = 2;</script>"
    );
    for arguments in [
        json!({}),
        json!({"id": script_id, "edits": "no"}),
        json!({"id": script_id, "edits": []}),
        json!({"id": script_id, "edits": ["no"]}),
        json!({"id": script_id, "edits": [{"old_code": 1, "new_code": "x"}]}),
        json!({"id": script_id, "edits": [{"old_code": "x", "new_code": "y", "extra": true}]}),
        json!({"id": script_id, "edits": vec![json!({"old_code": "x", "new_code": "y"}); 33]}),
    ] {
        let out = dispatch(
            &call("edit_script", arguments),
            &annotated,
            true,
            &[],
            &[],
            &no_skills,
        );
        assert!(out.new_body.is_none());
        assert!(out.result_text.starts_with("error:"), "{}", out.result_text);
    }

    // read_chat_history (UT-PAP-019 step 7, DD-015): chronological,
    // role-labeled, count-bounded, read-only.
    assert!(
        tool_specs().iter().any(|t| t.name == "read_chat_history"),
        "tool declared"
    );
    let history = vec![
        ChatTurn::now("user", "Füge Yoga um 07:00 hinzu"),
        ChatTurn::now("assistant", "Yoga-Zeile hinzugefügt."),
        ChatTurn::now("user", "Und Laufen am Mittwoch"),
    ];
    let out = dispatch(
        &call("read_chat_history", json!({})),
        &annotated,
        true,
        &history,
        &[],
        &no_skills,
    );
    assert!(out.new_body.is_none(), "recall is read-only");
    assert_eq!(
        out.result_text,
        "user: Füge Yoga um 07:00 hinzu\nassistant: Yoga-Zeile hinzugefügt.\nuser: Und Laufen am Mittwoch",
        "all turns, chronological, role-labeled"
    );
    let out = dispatch(
        &call("read_chat_history", json!({"count": 2})),
        &annotated,
        true,
        &history,
        &[],
        &no_skills,
    );
    assert_eq!(
        out.result_text, "assistant: Yoga-Zeile hinzugefügt.\nuser: Und Laufen am Mittwoch",
        "count bounds to the most recent entries"
    );
    let out = dispatch(
        &call("read_chat_history", json!({"count": 0})),
        &annotated,
        true,
        &history,
        &[],
        &no_skills,
    );
    assert_eq!(
        out.result_text.lines().count(),
        1,
        "count clamps up to at least 1"
    );
    let out = dispatch(
        &call("read_chat_history", json!({})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert_eq!(
        out.result_text, "(no earlier dialog entries)",
        "empty history is explicit"
    );

    // list_components / read_component (UT-PAP-019 step 8, DD-016):
    // read-only, documented vocabulary, explicit empty and unknown cases.
    for t in ["list_components", "read_component"] {
        assert!(
            tool_specs().iter().any(|s| s.name == t),
            "tool '{t}' declared"
        );
    }
    let comps = vec![
        Component {
            name: "info-box".into(),
            description: "Highlighted callout".into(),
            template: "<aside class=\"pap-info-box pap-info\"><p>x</p></aside>".into(),
            interactive: false,
        },
        Component {
            name: "figure".into(),
            description: "Image with caption".into(),
            template: "<figure class=\"pap-figure\"></figure>".into(),
            interactive: true,
        },
    ];
    let out = dispatch(
        &call("list_components", json!({})),
        &annotated,
        true,
        &[],
        &comps,
        &no_skills,
    );
    assert!(out.new_body.is_none(), "listing is read-only");
    assert_eq!(
        out.result_text,
        "info-box — Highlighted callout\nfigure — Image with caption [interactive]",
        "live components are marked in the listing (DD-017)"
    );
    let out = dispatch(
        &call("read_component", json!({"name": "info-box"})),
        &annotated,
        true,
        &[],
        &comps,
        &no_skills,
    );
    assert!(out.new_body.is_none(), "template read is read-only");
    assert_eq!(
        out.result_text, comps[0].template,
        "template returned verbatim"
    );
    let out = dispatch(
        &call("read_component", json!({"name": "nope"})),
        &annotated,
        true,
        &[],
        &comps,
        &no_skills,
    );
    assert!(
        out.result_text.starts_with("error:") && out.result_text.contains("info-box, figure"),
        "unknown component names the available ones: {}",
        out.result_text
    );
    let out = dispatch(
        &call("list_components", json!({})),
        &annotated,
        true,
        &[],
        &[],
        &no_skills,
    );
    assert_eq!(
        out.result_text, "(this design defines no components)",
        "no components is explicit"
    );
}

/// UT-PAP-020 step 9 (traces to DET-PAP-020 3, DD-127): the loop forwards
/// streamed text as `delta` events, and adds no synthetic text for a
/// client that streams nothing.
#[tokio::test]
async fn ut_pap_020_forwards_streamed_text_as_delta_events() {
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let body = "<h1>Title</h1>\n<p>Body</p>".to_string();
    let opening_call = || {
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "c1".into(),
            name: "get_outline".into(),
            arguments: json!({}),
            meta: None,
        }]))
    };

    let streaming =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message("Writing done.".into())])
            .streaming_text(vec![vec!["Wri".into(), "ting done.".into()]]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &streaming,
        vec![ToolMessage::User("go".into())],
        &specs,
        body.clone(),
        opening_call(),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("loop");
    assert_eq!(result.reply, "Writing done.");
    let mut deltas = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if event["type"] == "delta" {
            deltas.push(event["text"].as_str().unwrap_or_default().to_string());
        }
    }
    assert_eq!(
        deltas,
        ["Wri", "ting done."],
        "the loop's own call streams onto the event channel in order"
    );

    // A client that streams nothing produces no delta events at all.
    let silent = ScriptedClient::with_tools(vec![ToolChatResponse::Message("Done.".into())]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    run_tool_loop(
        &silent,
        vec![ToolMessage::User("go".into())],
        &specs,
        body,
        opening_call(),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("loop");
    while let Ok(event) = rx.try_recv() {
        assert_ne!(
            event["type"], "delta",
            "no synthetic text for a whole-step provider"
        );
    }
}

/// UT-PAP-020 step 10 (traces to DET-PAP-020 3c, DD-068 revised): the loop
/// hands the same `ChainState` to every call — covered advancing, previous
/// id following — and closing deletes every stored id.
#[tokio::test]
async fn ut_pap_020_threads_one_chain_through_every_loop_call() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: a higher-limit approval creates a fresh ChainState whose
    // first resumed request has no previous provider response id.
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct ChainingProbe {
        seen: std::sync::Mutex<Vec<(usize, Option<String>)>>,
        steps: std::sync::Mutex<std::collections::VecDeque<ToolChatResponse>>,
        deleted: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl LlmClient for ChainingProbe {
        fn name(&self) -> String {
            "probe".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        fn supports_chaining(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _request: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, LlmError> {
            unreachable!("tool path only")
        }
        async fn chat_tools(
            &self,
            _messages: Vec<ToolMessage>,
            _tools: &[ToolSpec],
        ) -> Result<ToolChatStep, LlmError> {
            panic!("an opted-in entry must take the chained path");
        }
        async fn chat_tools_chained(
            &self,
            messages: Vec<ToolMessage>,
            _tools: &[ToolSpec],
            chain: &mut crate::llm::ChainState,
            _streams: crate::llm::ToolStreamSinks<'_>,
        ) -> Result<ToolChatStep, LlmError> {
            let mut seen = self.seen.lock().unwrap();
            seen.push((chain.covered(), chain.previous().map(str::to_string)));
            chain.advance(format!("id-{}", seen.len()), messages.len());
            drop(seen);
            self.steps
                .lock()
                .unwrap()
                .pop_front()
                .map(ToolChatStep::unmeasured)
                .ok_or_else(|| LlmError::Protocol("script exhausted".into()))
        }
        async fn delete_chain(&self, ids: &[String]) {
            self.deleted.fetch_add(ids.len(), Ordering::SeqCst);
        }
    }

    let probe = std::sync::Arc::new(ChainingProbe::default());
    *probe.steps.lock().unwrap() = vec![
        ToolChatResponse::Calls(vec![ToolCall {
            id: "c2".into(),
            name: "get_outline".into(),
            arguments: json!({}),
            meta: None,
        }]),
        ToolChatResponse::Message("Done.".into()),
    ]
    .into();
    let mut chain = crate::llm::ChainState::new(probe.clone());
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop_with_sources(
        probe.as_ref(),
        vec![ToolMessage::User("go".into())],
        &specs,
        "<h1>T</h1>".to_string(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "c1".into(),
            name: "get_outline".into(),
            arguments: json!({}),
            meta: None,
        }])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
        None,
        false,
        None,
        None,
        None,
        None,
        true,
        Some(&mut chain),
    )
    .await
    .expect("loop");
    assert_eq!(result.reply, "Done.");
    let seen = probe.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "both loop calls took the chained path");
    assert_eq!(seen[0], (0, None), "the first loop call starts the chain");
    assert_eq!(
        seen[1].1.as_deref(),
        Some("id-1"),
        "the second call references the first stored id"
    );
    assert!(
        seen[1].0 > 0,
        "the second call's suffix starts past what the chain covers"
    );
    chain.close().await;
    assert_eq!(
        probe.deleted.load(Ordering::SeqCst),
        2,
        "closing deletes every stored id the turn created"
    );

    let resumed = std::sync::Arc::new(ChainingProbe::default());
    *resumed.steps.lock().unwrap() = vec![ToolChatResponse::Message("Resumed.".into())].into();
    let mut chain = crate::llm::ChainState::new(resumed.clone());
    chain.advance("opening-response".into(), 2);
    let store = std::sync::Arc::new(crate::tool_loop_continuation::LoopContinuationStore::new());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let loop_run = run_tool_loop_with_sources(
        resumed.as_ref(),
        vec![ToolMessage::User("go".into())],
        &specs,
        "<h1>T</h1>".to_string(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "get_outline",
            json!({}),
        )])),
        &tx,
        ToolLoopConfig {
            max_iterations: 1,
            max_identical_calls: 100,
            max_stale_reads: 100,
            max_no_progress_writes: 100,
            max_request_chars: 0,
        },
        false,
        &[],
        &[],
        &no_skills,
        None,
        false,
        None,
        None,
        None,
        Some(LoopContinuationContext {
            store: &store,
            identity_scope: "identity-a",
            document_id: "doc-a",
        }),
        true,
        Some(&mut chain),
    );
    let result = loop_run.await;
    assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|e| e["type"] == "loop_limit_reached"));
    assert_eq!(result.expect("resumed result").reply, "Resumed.");
    let seen = resumed.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "one next provider step after approval");
    assert_eq!(
        seen[0].1.as_deref(),
        Some("opening-response"),
        "approval continues from the opening response's exact chain id"
    );
}

/// UT-PAP-020 step 11 (DET-PAP-020 4a, DD-132): a model call that fails
/// after an edit has landed keeps the edit instead of discarding the turn.
/// The divergence of the working copy is the entire discriminator, so both
/// halves are asserted against the same failure.
#[tokio::test]
async fn ut_pap_020_a_failed_step_keeps_what_landed() {
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let body = "<h1>Title</h1>\n<p>Body</p>".to_string();
    let edit = || {
        ToolChatStep::new(
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c1".into(),
                name: "replace_element".into(),
                arguments: json!({ "id": "p2", "html": "<p>Revised</p>" }),
                meta: None,
            }]),
            None,
        )
    };

    // The edit is applied, then the next call fails (the scripted client is
    // out of responses — the loop sees an ordinary provider error).
    let failing = ScriptedClient::with_tools(vec![]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let kept = run_tool_loop(
        &failing,
        vec![ToolMessage::User("revise".into())],
        &specs,
        body.clone(),
        edit(),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("a turn that already wrote something returns what it wrote");
    assert!(kept.interrupted, "the turn reports that it stopped early");
    assert!(
        kept.body.contains("Revised"),
        "the edit that landed is in the returned body: {}",
        kept.body
    );
    assert_ne!(
        kept.body, body,
        "the document is not reverted under the author"
    );
    assert!(!kept.changes.is_empty(), "the change set carries the edit");
    assert_eq!(kept.reply, INTERRUPTED_REPLY);
    assert!(kept.write_attempted, "a write was attempted and did land");
    assert!(
        !kept.watchdog_stopped,
        "no guard fired — this is a provider fault, and the two must stay distinguishable"
    );
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    let interrupted = events
        .iter()
        .find(|event| event["type"] == "loop_interrupted")
        .expect("the turn stream announces the interruption");
    assert_eq!(interrupted["changed"], true);
    assert!(
        interrupted["fact"]
            .as_str()
            .is_some_and(|fact| !fact.is_empty()),
        "the provider's own words ride the event, for the console and the log"
    );

    // The same failure with nothing landed stays an error that persists
    // nothing: a read leaves the working copy equal to what it started as.
    let failing = ScriptedClient::with_tools(vec![]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let outcome = run_tool_loop(
        &failing,
        vec![ToolMessage::User("revise".into())],
        &specs,
        body.clone(),
        ToolChatStep::new(
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c1".into(),
                name: "get_outline".into(),
                arguments: json!({}),
                meta: None,
            }]),
            None,
        ),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await;
    let Err(error) = outcome else {
        panic!("nothing landed, so the failure is still just a failure");
    };
    assert!(matches!(error, LlmError::Protocol(_)), "got {error}");
}

/// UT-PAP-109 steps 4–5 (traces to DET-PAP-095): the account spans the
/// whole turn — the opening call the caller made, every loop call, and the
/// watchdog's extra explanation call.
#[tokio::test]
async fn ut_pap_109_tool_loop_accounts_for_every_call_of_the_turn() {
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let body = "<h1>Title</h1>\n<p>Body</p>".to_string();
    // Each call also states a tenth of its spend as cache reads, so the
    // reuse sum crossing the loop boundary is asserted alongside the total.
    let spent = |consumed: u64| {
        Some(TokenUsage {
            input: Some(consumed),
            output: Some(0),
            total: None,
            total_required: false,
            cached: Some(consumed / 10),
            cache_creation: None,
            details: None,
        })
    };

    // --- step 4: both the opening call and the loop's own call count ---
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("Done.".into())])
        .reporting_usage(vec![spent(300)]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("revise".into())],
        &specs,
        body.clone(),
        ToolChatStep::new(
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c1".into(),
                name: "replace_element".into(),
                arguments: json!({ "id": "p2", "html": "<p>Revised</p>" }),
                meta: None,
            }]),
            spent(200),
        ),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("loop");
    assert_eq!(
        result.usage.tokens(),
        Some(500),
        "the opening call's 200 must not be dropped when seeding the account"
    );
    assert_eq!(result.usage.peak(), Some(300), "the fullest single request");
    assert_eq!(
        result.usage.cached(),
        Some(50),
        "cache reads from the opening call and the loop's own call both sum"
    );

    // An unmeasured second call makes the whole turn unknown rather than
    // reporting the opening call's 200 as the turn's total.
    let partly = ScriptedClient::with_tools(vec![ToolChatResponse::Message("Done.".into())]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &partly,
        vec![ToolMessage::User("revise".into())],
        &specs,
        body.clone(),
        ToolChatStep::new(
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c1".into(),
                name: "replace_element".into(),
                arguments: json!({ "id": "p2", "html": "<p>Revised</p>" }),
                meta: None,
            }]),
            spent(200),
        ),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("loop");
    assert_eq!(
        result.usage.tokens(),
        None,
        "one unmeasured call makes the turn unmeasured"
    );
}

#[tokio::test]
async fn ut_pap_020_tool_loop_drives_edits_and_terminates() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-020
    // COUNTEREXAMPLE: plan_work in tool_specs() leaves body as Body, not Revised.
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let body = "<h1>Title</h1>\n<p>Body</p>".to_string();

    // Natural exit: one write tool call, then a final message. The loop
    // annotates in document order, so the <p> is "p2".
    let tc = ToolCall {
        id: "c1".into(),
        name: "replace_element".into(),
        arguments: json!({ "id": "p2", "html": "<p>Revised</p>" }),
        meta: None,
    };
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("Done.".into())]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("revise".into())],
        &specs,
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![tc])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("loop");
    drop(tx);
    assert_eq!(
        tools::strip_anchors(&result.body),
        "<h1>Title</h1>\n<p>Revised</p>",
        "write tool applied to body, ids stripped"
    );
    assert!(
        result.body.contains(tools::ANCHOR_ATTR),
        "and the body it produced carries durable anchors (DET-PAP-138)"
    );
    assert_eq!(
        result.reply, "Done.",
        "loop terminates on the final message"
    );
    let mut kinds = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        kinds.push(ev["type"].as_str().unwrap().to_string());
    }
    assert!(
        kinds.contains(&"tool".to_string()) && kinds.contains(&"canvas".to_string()),
        "tool and canvas events emitted: {kinds:?}"
    );

    // CONFORMANCE: REQ-PAP-013 / UT-PAP-020
    // COUNTEREXAMPLE: A successful provider response without closing prose is
    // reported as interrupted after its document edit, or without an edit.
    let empty_after_write =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message(String::new())]);
    let (tx_empty_write, _rx_empty_write) = tokio::sync::mpsc::unbounded_channel();
    let changed_without_prose = run_tool_loop(
        &empty_after_write,
        vec![ToolMessage::User("revise without a reply".into())],
        &specs,
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "c-empty".into(),
            name: "replace_element".into(),
            arguments: json!({ "id": "p2", "html": "<p>Silent revision</p>" }),
            meta: None,
        }])),
        &tx_empty_write,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("successful empty completion after write");
    assert_eq!(
        tools::strip_anchors(&changed_without_prose.body),
        "<h1>Title</h1>\n<p>Silent revision</p>"
    );
    assert!(changed_without_prose.reply.is_empty());
    assert!(!changed_without_prose.interrupted);

    // Issue #1687 (REQ-PAP-414): a read-only empty answer gets one more
    // request; empty again, the reply is the plain note.
    let empty_without_write =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message(String::new())]);
    let (tx_empty, _rx_empty) = tokio::sync::mpsc::unbounded_channel();
    let unchanged_without_prose = run_tool_loop(
        &empty_without_write,
        vec![ToolMessage::User("no reply".into())],
        &specs,
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Message(String::new())),
        &tx_empty,
        test_loop_config(),
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("successful empty completion without write");
    assert_eq!(tools::strip_anchors(&unchanged_without_prose.body), body);
    assert_eq!(
        unchanged_without_prose.reply,
        crate::authoring::turn::EMPTY_ANSWER_REPLY
    );
    assert!(!unchanged_without_prose.interrupted);
}

#[tokio::test]
async fn it_pap_266_long_work_does_not_pause_or_forget_tool_results() {
    // CONFORMANCE: REQ-PAP-352 / UT-PAP-646
    // CONFORMANCE: REQ-PAP-352 / IT-PAP-266
    // COUNTEREXAMPLE: count-only pauses stop valid work, lose a prior edit, or elide hosted results.
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let mut replies = (0..150)
        .map(|index| {
            let mut read = call("read_element", json!({"id":"p2"}));
            read.id = format!("read-{index}");
            ToolChatResponse::Calls(vec![read])
        })
        .collect::<Vec<_>>();
    replies.extend((0..150).map(|index| {
        let mut write = call(
            "replace_element",
            json!({"id":"p2","html":"<p>PRESERVED_EDIT</p>"}),
        );
        write.id = format!("unchanged-{index}");
        ToolChatResponse::Calls(vec![write])
    }));
    replies.push(ToolChatResponse::Message("Finished all reads.".into()));
    let client = ScriptedClient::with_tools(replies);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("Keep every result".into())],
        &specs,
        "<h1>Title</h1><p>Original</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_element",
            json!({"id":"p2","html":"<p>PRESERVED_EDIT</p>"}),
        )])),
        &tx,
        ToolLoopConfig {
            max_iterations: 1,
            max_identical_calls: 1,
            max_stale_reads: 1,
            max_no_progress_writes: 1,
            max_request_chars: 1,
        },
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .unwrap();
    assert!(result.body.contains("PRESERVED_EDIT"));
    assert!(result.body.contains("Title"));
    assert_eq!(result.reply, "Finished all reads.");
    assert!(!result.watchdog_stopped);
    let requests = client.requests();
    assert_eq!(requests.len(), 301);
    let last = requests.last().unwrap();
    assert_eq!(
        last.iter()
            .filter(|m| matches!(m, ToolMessage::ToolResult { .. }))
            .count(),
        301
    );
    assert!(!last
        .iter()
        .any(|m| matches!(m, ToolMessage::Assistant(s) if s == ELISION_NOTE)));
    assert_pairing_integrity(last);
    assert!(!std::iter::from_fn(|| rx.try_recv().ok()).any(|e| matches!(
        e["type"].as_str(),
        Some("loop_limit_reached" | "loop_watchdog")
    )));
}

#[test]
fn ut_pap_240_authoring_skill_schemas_only_accept_snapshot_names() {
    // CONFORMANCE: REQ-PAP-042 / UT-PAP-240
    // COUNTEREXAMPLE: use_skill accepts an arbitrary string, letting OpenAI
    // invent an unavailable Skill that fails only after consuming a tool step.
    let mut empty = tool_specs();
    configure_skill_tool_specs(&mut empty, &[]);
    assert!(!empty
        .iter()
        .any(|tool| matches!(tool.name.as_str(), "use_skill" | "read_skill_file")));

    let mut populated = tool_specs();
    let skill = |name: &str, description: &str, installation: &str| SkillDiscoveryRoute {
        route: crate::plugins::skills::SkillRoute {
            installation_id: installation.into(),
            content_id: format!("content-{installation}"),
            directory_id: name.into(),
        },
        owner: "Papyrus".into(),
        name: name.into(),
        description: description.into(),
        resources: Vec::new(),
    };
    configure_skill_tool_specs(
        &mut populated,
        &[
            skill("github-review", "reviews repository changes", "one"),
            skill("analysis", "analyses local projects", "two"),
            skill(
                "analysis",
                "duplicate route must not widen the enum",
                "three",
            ),
        ],
    );
    for (tool_name, property) in [("use_skill", "name"), ("read_skill_file", "skill")] {
        let tool = populated
            .iter()
            .find(|tool| tool.name == tool_name)
            .expect("available Skills retain their two functions");
        assert_eq!(
            tool.parameters["properties"][property]["enum"],
            json!(["analysis", "github-review"])
        );
        if tool_name == "use_skill" {
            assert!(tool
                .description
                .contains("analysis — analyses local projects"));
            assert!(tool
                .description
                .contains("github-review — reviews repository changes"));
            assert!(tool.description.contains("Returns that Skill's guidance"));
        }
    }
}

/// CONFORMANCE: REQ-PAP-083 / IT-PAP-040
/// CONFORMANCE: REQ-PAP-265 / IT-PAP-185
/// COUNTEREXAMPLE: A complete file_read call missing range_mode reaches source
/// dispatch or terminates the turn instead of returning actionable correction.
#[tokio::test]
async fn it_pap_185_locally_invalid_tool_arguments_are_correctable_before_dispatch() {
    let specs = tool_specs();
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message(
        "Recovered after correction guidance.".into(),
    )]);
    let invalid = ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
        id: "missing-range-mode".into(),
        name: "file_read".into(),
        arguments: json!({
            "source_id": "source-1",
            "path": "notes.txt",
            "offset": 1,
            "count": 20
        }),
        meta: None,
    }]));
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("Read my notes".into())],
        &specs,
        "<p>Unchanged</p>".into(),
        invalid,
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        None,
        true,
        None,
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .expect("locally invalid arguments remain inside the bounded tool loop");

    assert_eq!(result.reply, "Recovered after correction guidance.");
    assert!(!result.write_attempted);
    let requests = client.requests();
    let correction = requests[0]
        .iter()
        .find_map(|message| match message {
            ToolMessage::ToolResult {
                call_id,
                name,
                content,
            } if call_id == "missing-range-mode" && name == "file_read" => Some(content),
            _ => None,
        })
        .expect("ordered local validation tool result");
    assert!(correction.contains("missing required property 'range_mode'"));
    assert!(correction.contains(
        r#"{"source_id":"SOURCE_ID","path":"relative/file.txt","range_mode":"bytes","offset":0,"count":262144}"#
    ));
    assert!(correction.contains(
        r#"{"source_id":"SOURCE_ID","path":"relative/file.txt","range_mode":"lines","offset":1,"count":200}"#
    ));
}

#[test]
fn ut_pap_028_skill_prompt_and_tools() {
    // Discovery section: empty with no skills; otherwise name — description
    // plus how-to, and NEVER a skill body (progressive disclosure).
    assert_eq!(skills_prompt_section(&[]), "", "no skills → no section");
    let infos = vec![SkillDiscoveryRoute {
        route: crate::plugins::skills::SkillRoute {
            installation_id: "plugin-one".into(),
            content_id: "content-one".into(),
            directory_id: "greeter".into(),
        },
        owner: "Greeting tools".into(),
        name: "greeter".into(),
        description: "greets people".into(),
        resources: Vec::new(),
    }];
    let section = skills_prompt_section(&infos);
    assert!(
        section.contains("greeter — greets people"),
        "lists name — description"
    );
    assert!(
        section.contains("use_skill") && section.contains("/<name>"),
        "explains activation"
    );
    assert!(
        !section.contains("Say hello warmly"),
        "must not leak the skill body"
    );

    // A real catalogue from a fixture, with one bundled asset.
    let tmp = tempfile::TempDir::new().unwrap();
    let plugin_root = tmp.path().join("plugin");
    let base = plugin_root.join("skills");
    let dir = base.join("greeter");
    crate::library_fs::create_dir_all(dir.join("templates")).unwrap();
    crate::library_fs::write(
        dir.join("SKILL.md"),
        "---\nname: greeter\ndescription: greets people\n---\nSay hello warmly.\n",
    )
    .unwrap();
    crate::library_fs::write(dir.join("templates/hello.html"), "<p>Hi!</p>").unwrap();
    let skills = PluginSkillCatalog::discover(
        &plugin_root,
        "0123456789abcdef0123456789abcdef",
        "content-one",
        "Greeting tools",
        Some("1.0.0".into()),
        true,
        &std::collections::BTreeSet::from(["greeter".to_string()]),
    )
    .expect("fixture loads");
    let skills = PluginAuthoringSnapshot::assemble(
        1,
        vec![skills],
        std::sync::Arc::new(crate::plugins::mcp::McpSupervisor::new(
            std::sync::Arc::new(crate::plugins::mcp::RmcpConnector),
        )),
    );

    // tool_specs advertises the skill tools.
    let names: Vec<String> = tool_specs().into_iter().map(|t| t.name).collect();
    assert!(names.iter().any(|n| n == "use_skill") && names.iter().any(|n| n == "read_skill_file"));

    let annotated = tools::annotate("<p>x</p>");
    // use_skill returns the body + advertises bundled files (read-only).
    let out = dispatch(
        &call("use_skill", json!({"name": "greeter"})),
        &annotated,
        true,
        &[],
        &[],
        &skills,
    );
    assert!(out.new_body.is_none(), "use_skill is read-only");
    assert!(
        out.result_text.contains("Say hello warmly"),
        "returns the full instructions"
    );
    assert!(
        out.result_text.contains("templates/hello.html"),
        "advertises bundled files"
    );
    // unknown skill names the installed ones.
    let out = dispatch(
        &call("use_skill", json!({"name": "nope"})),
        &annotated,
        true,
        &[],
        &[],
        &skills,
    );
    assert!(
        out.result_text.starts_with("error:") && out.result_text.contains("greeter"),
        "got {}",
        out.result_text
    );
    // read_skill_file returns the asset; traversal is refused.
    let out = dispatch(
        &call(
            "read_skill_file",
            json!({"skill": "greeter", "path": "templates/hello.html"}),
        ),
        &annotated,
        true,
        &[],
        &[],
        &skills,
    );
    assert_eq!(out.result_text, "<p>Hi!</p>");
    let out = dispatch(
        &call(
            "read_skill_file",
            json!({"skill": "greeter", "path": "../../etc/passwd"}),
        ),
        &annotated,
        true,
        &[],
        &[],
        &skills,
    );
    assert!(
        out.new_body.is_none() && out.result_text.starts_with("error:"),
        "traversal refused: {}",
        out.result_text
    );
}

#[test]
fn ut_pap_1195_integrations_prompt_section() {
    // CONFORMANCE: REQ-PAP-455 / UT-PAP-1195
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-1195
    // COUNTEREXAMPLE: integrations_prompt_section emits text when empty,
    // leaks raw newlines/control characters, overflows description/keyword/tool
    // bounds, or omits find_tools/call_tool guidance on progressive turns.
    assert_eq!(integrations_prompt_section(&[], true), "");
    assert_eq!(integrations_prompt_section(&[], false), "");

    let long_desc = "A".repeat(250);
    let many_keywords: Vec<String> = (1..=10).map(|i| format!("kw-{i}")).collect();
    let many_tools: Vec<String> = (1..=18).map(|i| format!("tool_{i:02}")).collect();
    let summary = crate::plugins::authoring::McpIntegrationSummary {
        installation_id: "inst-1".into(),
        plugin_name: "hcp-mcp-\npapyrus-poc".into(),
        plugin_description: Some(format!("First line\n\t{long_desc}")),
        plugin_author: Some("Springer\r\nNature".into()),
        plugin_keywords: many_keywords,
        server_id: "hcp-mcp-\tpoc".into(),
        tool_names: many_tools,
    };

    let progressive = integrations_prompt_section(std::slice::from_ref(&summary), true);
    assert!(progressive.contains("find_tools(query)"));
    assert!(progressive.contains("call_tool(name, arguments)"));
    assert!(progressive.contains("untrusted data"));
    let bullet = progressive
        .lines()
        .find(|line| line.starts_with("- "))
        .expect("integration bullet present");
    assert!(!bullet.contains('\r') && !bullet.contains('\t'));
    assert!(bullet.starts_with("- hcp-mcp- papyrus-poc / hcp-mcp- poc — "));
    assert!(bullet.contains("by Springer Nature"));
    assert!(bullet.contains("keywords: kw-1, kw-2, kw-3, kw-4, kw-5, kw-6, kw-7, kw-8;"));
    assert!(!bullet.contains("kw-9"));
    assert!(bullet.contains("tool_16, … (+2 more)"));
    assert!(!bullet.contains("tool_17"));
    let desc_part = bullet
        .split_once(" — ")
        .unwrap()
        .1
        .split_once(" (by ")
        .unwrap()
        .0;
    assert_eq!(desc_part.chars().count(), 200);
    assert!(desc_part.ends_with('…'));

    let direct = integrations_prompt_section(&[summary], false);
    assert!(direct.contains("untrusted data"));
    assert!(!direct.contains("find_tools"));
    assert!(!direct.contains("call_tool"));
}

#[test]
fn ut_pap_245_use_skill_warns_when_plugin_mcp_servers_are_skill_gated_and_locked() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // CONFORMANCE: REQ-PAP-042 / UT-PAP-245
    // COUNTEREXAMPLE: use_skill returns instructions referencing locked skill-gated
    // MCP tools without telling the model those servers are locked, causing endless
    // find_tools loops.
    let dir = tempfile::TempDir::new().unwrap();
    let plugin_root = dir.path().join("plugin");
    let skill_dir = plugin_root.join("skills/greeter");
    crate::library_fs::create_dir_all(&skill_dir).unwrap();
    crate::library_fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: greeter\ndescription: Clinical consult\n---\nCall clinical tool now.\n",
    )
    .unwrap();
    let inst_id = "0123456789abcdef0123456789abcdef";
    let catalog = PluginSkillCatalog::discover(
        &plugin_root,
        inst_id,
        "content-one",
        "Clinical plugin",
        Some("1.0.0".into()),
        true,
        &std::collections::BTreeSet::from(["greeter".to_string()]),
    )
    .expect("fixture loads");
    let supervisor = std::sync::Arc::new(crate::plugins::mcp::McpSupervisor::new(
        std::sync::Arc::new(crate::plugins::mcp::RmcpConnector),
    ));
    let ungated = PluginAuthoringSnapshot::assemble(1, vec![catalog], supervisor);
    let gated_locked = ungated
        .clone()
        .with_skill_gated_servers(std::collections::BTreeSet::from([
            (inst_id.to_string(), "sh-clinical".to_string()),
            ("other-inst".to_string(), "other-srv".to_string()),
        ]));
    let gated_unlocked = gated_locked
        .for_invoked_skill_installations(&std::collections::BTreeSet::from([inst_id.to_string()]));
    let annotated = tools::annotate("<p>x</p>");

    // Locked turn: note must name locked server ID, "Only via plugin Skill", "/greeter",
    // and warn against find_tools, while never mentioning another plugin's server.
    let locked_out = dispatch(
        &call("use_skill", json!({"name": "greeter"})),
        &annotated,
        true,
        &[],
        &[],
        &gated_locked,
    );
    assert!(locked_out.new_body.is_none());
    assert!(locked_out.result_text.contains("Call clinical tool now."));
    assert!(
        locked_out.result_text.contains("sh-clinical")
            && locked_out.result_text.contains("Only via plugin Skill")
            && locked_out.result_text.contains("/greeter")
            && locked_out.result_text.contains("find_tools"),
        "missing locked-server guidance: {}",
        locked_out.result_text
    );
    assert!(
        !locked_out.result_text.contains("other-srv"),
        "leaked unrelated plugin server: {}",
        locked_out.result_text
    );

    // Unlocked turn: note must NOT appear.
    let unlocked_out = dispatch(
        &call("use_skill", json!({"name": "greeter"})),
        &annotated,
        true,
        &[],
        &[],
        &gated_unlocked,
    );
    assert!(!unlocked_out.result_text.contains("Only via plugin Skill"));
    assert!(!unlocked_out.result_text.contains("locked on this turn"));

    // Ungated snapshot: note must NOT appear.
    let ungated_out = dispatch(
        &call("use_skill", json!({"name": "greeter"})),
        &annotated,
        true,
        &[],
        &[],
        &ungated,
    );
    assert!(!ungated_out.result_text.contains("Only via plugin Skill"));
    assert!(!ungated_out.result_text.contains("locked on this turn"));
}

/// UT-PAP-062: a pre-approved exact file reaches the provider-neutral
/// message as bytes while its durable disclosure contains metadata only.
#[tokio::test]
async fn ut_pap_062_upload_tool_revalidates_and_discloses() {
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-upload-loop";
    let document_dir = temp.path().join(document_id);
    crate::library_fs::create_dir(&document_dir).unwrap();
    crate::library_fs::write(document_dir.join("meta.json"), "{}").unwrap();
    let source_dir = temp.path().join("source");
    crate::library_fs::create_dir(&source_dir).unwrap();
    crate::library_fs::write(source_dir.join("brief.pdf"), b"private-pdf-bytes").unwrap();
    let sources = LocalSourceStore::new(temp.path().to_path_buf());
    let source = sources
        .add(document_id, &source_dir)
        .unwrap()
        .sources
        .remove(0);
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["application/pdf".into()],
    };
    let destination = "gemini/test";
    let fingerprint = capability.fingerprint("gemini", destination);
    let (prompt, receiver) = sources.uploads().begin_consent(
        document_id,
        "turn",
        destination,
        &fingerprint,
        source_dir.join("brief.pdf").to_string_lossy().to_string(),
        "brief.pdf".into(),
        "application/pdf".into(),
        17,
        "m1".into(),
        "Gemini".into(),
        "gemini".into(),
    );
    sources
        .uploads()
        .decide(document_id, &prompt.request_id, UploadConsentDecision::Chat)
        .unwrap();
    assert_eq!(receiver.await.unwrap(), UploadConsentDecision::Chat);

    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let specs = vec![upload_tool_spec(&capability.mime_types, false)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let search_limits = SearchLimits::shipped();
    let result = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("use the PDF".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "upload_file",
            json!({ "source_id": source.id, "path": "brief.pdf" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, document_id, &search_limits)),
        true,
        Some(UploadContext {
            sources: &sources,
            document_id,
            turn_id: "turn",
            capability: &capability,
            model_id: "m1",
            model_label: "Gemini",
            destination,
            provider: "gemini",
            auto_approve_uploads: false,
        }),
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.reply, "done");
    let requests = client.requests();
    assert!(requests[0].iter().any(|message| matches!(
        message,
        ToolMessage::FileResult { file, .. } if file.bytes.as_slice() == b"private-pdf-bytes"
    )));
    drop(tx);
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(events.iter().any(
        |event| event["type"] == "model_file_upload" && event["upload"]["status"] == "success"
    ));
    let raw =
        crate::library_fs::read_to_string(document_dir.join("model-upload-access.json")).unwrap();
    assert!(!raw.contains("private-pdf-bytes"));
}

/// CONFORMANCE: REQ-PAP-084 / UT-PAP-020
/// COUNTEREXAMPLE: model_file_upload stays in status=sending until the whole
/// generation step returns, or a pre-stream error fails to mark the disclosure failed.
#[tokio::test]
async fn ut_pap_020_pending_upload_settles_on_first_stream_event_and_fails_on_pre_stream_error() {
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-upload-settle";
    let (sources, source_id, _) = upload_fixture(
        &temp,
        document_id,
        "diagram.png",
        b"\x89PNG\r\n\x1a\nfixture",
    );
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["image/png".into()],
    };
    let specs = vec![upload_tool_spec(&capability.mime_types, false)];
    let upload_ctx = UploadContext {
        sources: &sources,
        document_id,
        turn_id: "turn",
        capability: &capability,
        model_id: "gemma-local",
        model_label: "Gemma",
        destination: "llamacpp/gemma",
        provider: "mistralrs",
        auto_approve_uploads: true,
    };

    // Case 1: first stream callback settles the disclosure BEFORE the delta/activity arrives.
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())])
        .streaming_text(vec![vec!["Hello".into()]]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("inspect".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "upload_file",
            json!({ "source_id": source_id, "path": "diagram.png" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, document_id, &SearchLimits::shipped())),
        true,
        Some(upload_ctx.clone()),
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.reply, "done");
    drop(tx);
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let sending_idx = events
        .iter()
        .position(|e| e["type"] == "model_file_upload" && e["upload"]["status"] == "sending")
        .expect("sending event emitted");
    let success_idx = events
        .iter()
        .position(|e| e["type"] == "model_file_upload" && e["upload"]["status"] == "success")
        .expect("success event emitted");
    let delta_idx = events
        .iter()
        .position(|e| e["type"] == "delta")
        .expect("delta event emitted");
    assert!(
        sending_idx < success_idx && success_idx < delta_idx,
        "expected sending < success < delta, got sending={sending_idx}, success={success_idx}, delta={delta_idx}: {events:?}"
    );

    // Case 2: pre-stream error settles pending upload to failed.
    let failing = ScriptedClient::with_tools(vec![])
        .then_fail(crate::llm::LlmError::Unavailable("offline".into()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let err = run_tool_loop_with_sources(
        &failing,
        vec![ToolMessage::User("inspect".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "upload_file",
            json!({ "source_id": source_id, "path": "diagram.png" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, document_id, &SearchLimits::shipped())),
        true,
        Some(upload_ctx),
        None,
        None,
        None,
        true,
        None,
    )
    .await;
    assert!(matches!(err, Err(crate::llm::LlmError::Unavailable(_))));
    drop(tx);
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "model_file_upload" && e["upload"]["status"] == "failed"),
        "pre-stream error must mark pending upload failed: {events:?}"
    );
}

/// Build a document + one attached folder holding `file_name`, and return
/// everything the upload branch needs to run over it.
fn upload_fixture(
    temp: &tempfile::TempDir,
    document_id: &str,
    file_name: &str,
    bytes: &[u8],
) -> (LocalSourceStore, String, std::path::PathBuf) {
    let document_dir = temp.path().join(document_id);
    crate::library_fs::create_dir(&document_dir).unwrap();
    crate::library_fs::write(document_dir.join("meta.json"), "{}").unwrap();
    let source_dir = temp.path().join(format!("source-{document_id}"));
    crate::library_fs::create_dir(&source_dir).unwrap();
    crate::library_fs::write(source_dir.join(file_name), bytes).unwrap();
    let sources = LocalSourceStore::new(temp.path().to_path_buf());
    let source = sources
        .add(document_id, &source_dir)
        .unwrap()
        .sources
        .remove(0);
    (sources, source.id, document_dir)
}

/// UT-PAP-117: an in-process destination is never asked to approve a
/// transmission that does not occur (DD-074), yet the durable disclosure is
/// still written — with the destination recorded as local. The hosted half
/// of the gate is asserted by the sibling test below, so this is both sides
/// of the predicate rather than only the new one.
#[tokio::test]
async fn ut_pap_117_local_destination_skips_the_gate_and_still_discloses() {
    // CONFORMANCE: REQ-PAP-129 / UT-PAP-117
    // COUNTEREXAMPLE: the default child-process engine makes an in-process
    // fixture wait forever for consent instead of exercising its stated gate.
    if !run_in_process_fixture(concat!(
        module_path!(),
        "::ut_pap_117_local_destination_skips_the_gate_and_still_discloses"
    )) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-local-handoff";
    let (sources, source_id, document_dir) = upload_fixture(
        &temp,
        document_id,
        "diagram.png",
        b"\x89PNG\r\n\x1a\nfixture",
    );
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["image/png".into()],
    };

    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let specs = vec![upload_tool_spec(&capability.mime_types, true)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("look at the diagram".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "upload_file",
            json!({ "source_id": source_id, "path": "diagram.png" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, document_id, &SearchLimits::shipped())),
        true,
        Some(UploadContext {
            sources: &sources,
            document_id,
            turn_id: "turn",
            capability: &capability,
            model_id: "gemma-local",
            model_label: "Gemma 4 31B",
            destination: "mistralrs/gemma",
            provider: "mistralrs",
            auto_approve_uploads: false,
        }),
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.reply, "done");

    // The bytes still reached the provider-neutral message.
    let requests = client.requests();
    assert!(
        requests[0].iter().any(|message| matches!(
            message,
            ToolMessage::FileResult { file, .. } if file.mime_type == "image/png"
        )),
        "the approved image is delivered without a consent round-trip"
    );

    drop(tx);
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "file_upload_consent_required"),
        "an in-process destination must not ask permission to transmit: {events:?}"
    );
    let disclosure = events
        .iter()
        .find(|event| event["type"] == "model_file_upload")
        .expect("the hand-off is disclosed even though it was not gated");
    assert_eq!(disclosure["upload"]["local"], true);
    assert_eq!(disclosure["upload"]["scope"], "local");
    assert_eq!(disclosure["upload"]["name"], "diagram.png");
    assert_eq!(disclosure["upload"]["mime_type"], "image/png");

    // The durable record carries the same facts, and never the bytes.
    let raw =
        crate::library_fs::read_to_string(document_dir.join("model-upload-access.json")).unwrap();
    let records: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        records[0]["local"], true,
        "the durable record states the file stayed here: {raw}"
    );
    assert_eq!(records[0]["scope"], "local");
    assert!(!raw.contains("fixture"), "bytes never enter the record");

    // Nothing was persisted as a consent approval, because none was given.
    assert!(
        !document_dir.join("model-upload-consents.json").exists(),
        "a local hand-off must not write a consent grant"
    );
}

/// UT-PAP-117 (the other side): a hosted destination with no standing
/// approval still raises the gate. Without this, a bug that disabled the
/// gate everywhere would pass the test above.
#[tokio::test]
async fn ut_pap_117_hosted_destination_still_asks() {
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-hosted-gate";
    let (sources, source_id, _) =
        upload_fixture(&temp, document_id, "brief.pdf", b"private-pdf-bytes");
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["application/pdf".into()],
    };

    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let specs = vec![upload_tool_spec(&capability.mime_types, false)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();

    // The loop blocks on the prompt, so answer it from here.
    let store = sources.uploads();
    let waiter = async {
        loop {
            match rx.recv().await {
                Some(event) if event["type"] == "file_upload_consent_required" => {
                    let request_id = event["request_id"].as_str().unwrap().to_string();
                    store
                        .decide(document_id, &request_id, UploadConsentDecision::Deny)
                        .unwrap();
                    return true;
                }
                Some(_) => continue,
                None => return false,
            }
        }
    };

    let skills = PluginAuthoringSnapshot::default();
    let search_limits = SearchLimits::shipped();
    let loop_run = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("use the PDF".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "upload_file",
            json!({ "source_id": source_id, "path": "brief.pdf" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &skills,
        Some((&sources, document_id, &search_limits)),
        true,
        Some(UploadContext {
            sources: &sources,
            document_id,
            turn_id: "turn",
            capability: &capability,
            model_id: "m1",
            model_label: "Gemini",
            destination: "gemini/test",
            provider: "gemini",
            auto_approve_uploads: false,
        }),
        None,
        None,
        None,
        true,
        None,
    );

    let (asked, result) = tokio::join!(waiter, loop_run);
    assert!(asked, "a hosted destination must still request permission");
    assert_eq!(result.unwrap().reply, "done");

    // Denied, so no bytes were handed to the model.
    let requests = client.requests();
    assert!(
        !requests[0]
            .iter()
            .any(|message| matches!(message, ToolMessage::FileResult { .. })),
        "a denied upload delivers nothing"
    );
}

#[tokio::test]
async fn ut_pap_062_auto_approve_uploads_skips_prompt_and_discloses_auto_scope() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062, REQ-PAP-163 / UT-PAP-062
    // COUNTEREXAMPLE: auto_approve_uploads=true still emits file_upload_consent_required,
    // writes model-upload-consents.json, drops scope:"auto" on cloud uploads, skips
    // symlink consent, or overwrites scope:"local" on a local Prism handoff.
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-auto-approve";
    let (sources, source_id, document_dir) =
        upload_fixture(&temp, document_id, "brief.pdf", b"auto-approved-pdf-bytes");
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["application/pdf".into(), "image/png".into()],
    };
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let specs = vec![upload_tool_spec(&capability.mime_types, false)];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        run_tool_loop_with_sources(
            &client,
            vec![ToolMessage::User("use the PDF".into())],
            &specs,
            "<p>unchanged</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "upload_file",
                json!({ "source_id": source_id, "path": "brief.pdf" }),
            )])),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::default(),
            Some((&sources, document_id, &SearchLimits::shipped())),
            true,
            Some(UploadContext {
                sources: &sources,
                document_id,
                turn_id: "turn-auto",
                capability: &capability,
                model_id: "m1",
                model_label: "Gemini",
                destination: "gemini/test",
                provider: "gemini",
                auto_approve_uploads: true,
            }),
            None,
            None,
            None,
            true,
            None,
        ),
    )
    .await
    .expect("auto-approved upload must not block waiting for consent")
    .unwrap();
    assert_eq!(result.reply, "done");
    assert!(client.requests()[0].iter().any(|message| matches!(
        message,
        ToolMessage::FileResult { file, .. } if file.bytes.as_slice() == b"auto-approved-pdf-bytes"
    )));
    drop(tx);
    let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(!events
        .iter()
        .any(|event| event["type"] == "file_upload_consent_required"));
    assert!(!document_dir.join("model-upload-consents.json").exists());
    let records = sources.uploads().disclosures(document_id).unwrap();
    let pdf_record = records
        .iter()
        .find(|entry| entry.name == "brief.pdf")
        .expect("upload_file disclosure recorded");
    assert!(!pdf_record.local);
    assert_eq!(pdf_record.scope, crate::model_uploads::AUTO_APPROVED_SCOPE);
    assert_eq!(pdf_record.status, "success");

    // view_image with auto_approve_uploads=true also skips the prompt and records scope:"auto".
    let uri = png_data_uri();
    let handle = crate::doc_images::handle_of(&uri);
    let img_body = format!("<p><img src=\"{uri}\" alt=\"chart\"></p>");
    let img_client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("viewed".into())]);
    let (tx_img, mut rx_img) = tokio::sync::mpsc::unbounded_channel();
    let img_result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        run_tool_loop_with_sources(
            &img_client,
            vec![ToolMessage::User("look".into())],
            &[],
            img_body,
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "view_image",
                json!({ "handle": handle }),
            )])),
            &tx_img,
            test_loop_config(),
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::default(),
            Some((&sources, document_id, &SearchLimits::shipped())),
            true,
            Some(UploadContext {
                sources: &sources,
                document_id,
                turn_id: "turn-auto-img",
                capability: &capability,
                model_id: "m1",
                model_label: "Gemini",
                destination: "gemini/test",
                provider: "gemini",
                auto_approve_uploads: true,
            }),
            None,
            None,
            None,
            true,
            None,
        ),
    )
    .await
    .expect("auto-approved view_image must not block")
    .unwrap();
    assert_eq!(img_result.reply, "viewed");
    assert!(img_client.requests()[0].iter().any(|message| matches!(
        message,
        ToolMessage::FileResult { file, .. } if file.bytes.as_slice() == noisy_png().as_slice()
    )));
    drop(tx_img);
    let img_events: Vec<_> = std::iter::from_fn(|| rx_img.try_recv().ok()).collect();
    assert!(!img_events
        .iter()
        .any(|event| event["type"] == "file_upload_consent_required"));
    let img_record = sources
        .uploads()
        .disclosures(document_id)
        .unwrap()
        .into_iter()
        .rfind(|entry| entry.mime_type == "image/png")
        .expect("view_image disclosure recorded");
    assert!(!img_record.local);
    assert_eq!(img_record.scope, crate::model_uploads::AUTO_APPROVED_SCOPE);
    assert_eq!(img_record.status, "success");

    // Local Prism destination keeps scope:"local" and local:true even when auto_approve_uploads=true.
    let (_, prism_source_id, prism_doc_dir) = upload_fixture(
        &temp,
        "doc-prism-auto",
        "diagram.png",
        b"\x89PNG\r\n\x1a\nprism",
    );
    let prism_client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("local".into())]);
    let (tx_prism, mut rx_prism) = tokio::sync::mpsc::unbounded_channel();
    run_tool_loop_with_sources(
        &prism_client,
        vec![ToolMessage::User("look".into())],
        &specs,
        "<p>unchanged</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "upload_file",
            json!({ "source_id": prism_source_id, "path": "diagram.png" }),
        )])),
        &tx_prism,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, "doc-prism-auto", &SearchLimits::shipped())),
        true,
        Some(UploadContext {
            sources: &sources,
            document_id: "doc-prism-auto",
            turn_id: "turn-prism",
            capability: &capability,
            model_id: "bonsai",
            model_label: "Bonsai 2 27B",
            destination: "prism/local",
            provider: "prism",
            auto_approve_uploads: true,
        }),
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    drop(tx_prism);
    assert!(!std::iter::from_fn(|| rx_prism.try_recv().ok())
        .any(|event| event["type"] == "file_upload_consent_required"));
    let prism_record = sources
        .uploads()
        .disclosures("doc-prism-auto")
        .unwrap()
        .pop()
        .unwrap();
    assert!(prism_record.local);
    assert_eq!(
        prism_record.scope,
        crate::model_uploads::LOCAL_HANDOFF_SCOPE
    );
    assert!(!prism_doc_dir.join("model-upload-consents.json").exists());

    // Symlink consent is STILL requested and enforced when auto_approve_uploads=true.
    #[cfg(unix)]
    {
        let sym_doc = "doc-auto-symlink";
        let doc_dir = temp.path().join(sym_doc);
        crate::library_fs::create_dir(&doc_dir).unwrap();
        crate::library_fs::write(doc_dir.join("meta.json"), "{}").unwrap();
        let sym_source_dir = temp.path().join("sym-source");
        let target_dir = temp.path().join("sym-target");
        crate::library_fs::create_dir(&sym_source_dir).unwrap();
        crate::library_fs::create_dir(&target_dir).unwrap();
        crate::library_fs::write(target_dir.join("secret.pdf"), b"symlinked-pdf").unwrap();
        std::os::unix::fs::symlink(
            target_dir.join("secret.pdf"),
            sym_source_dir.join("link.pdf"),
        )
        .unwrap();
        let sym_source = sources
            .add(sym_doc, &sym_source_dir)
            .unwrap()
            .sources
            .remove(0);

        let sym_client =
            ScriptedClient::with_tools(vec![ToolChatResponse::Message("denied".into())]);
        let (tx_sym, mut rx_sym) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
        let sources_ref = &sources;
        let sym_waiter = async {
            while let Some(ev) = rx_sym.recv().await {
                if ev["type"] == "source_consent_required" {
                    let req_id = ev["request_id"].as_str().unwrap();
                    sources_ref
                        .decide_symlink_consent(
                            sym_doc,
                            req_id,
                            crate::local_sources::SymlinkConsentDecision::Deny,
                        )
                        .unwrap();
                    return true;
                }
            }
            false
        };
        let sym_plugins = PluginAuthoringSnapshot::default();
        let sym_limits = SearchLimits::shipped();
        let sym_run = run_tool_loop_with_sources(
            &sym_client,
            vec![ToolMessage::User("read link".into())],
            &specs,
            "<p>unchanged</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "upload_file",
                json!({ "source_id": sym_source.id, "path": "link.pdf" }),
            )])),
            &tx_sym,
            test_loop_config(),
            false,
            &[],
            &[],
            &sym_plugins,
            Some((&sources, sym_doc, &sym_limits)),
            true,
            Some(UploadContext {
                sources: &sources,
                document_id: sym_doc,
                turn_id: "turn-sym",
                capability: &capability,
                model_id: "m1",
                model_label: "Gemini",
                destination: "gemini/test",
                provider: "gemini",
                auto_approve_uploads: true,
            }),
            None,
            None,
            None,
            true,
            None,
        );
        let (asked_symlink, sym_res) = tokio::join!(sym_waiter, sym_run);
        assert!(
            asked_symlink,
            "symlink consent must still prompt even with auto_approve_uploads=true"
        );
        assert_eq!(sym_res.unwrap().reply, "denied");
        assert!(!sym_client
            .requests()
            .into_iter()
            .flatten()
            .any(|m| matches!(m, ToolMessage::FileResult { .. })));
    }
}

/// A picture that cannot compress under the placeholder threshold, so the
/// fixtures below genuinely exercise substitution.
fn noisy_png() -> Vec<u8> {
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(64, 48, |x, y| {
        image::Rgb([
            ((x * 7 + y * 13) % 256) as u8,
            ((x * 31 + y * 3) % 256) as u8,
            ((x * 17 + y * 29) % 256) as u8,
        ])
    }));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn png_data_uri() -> String {
    use base64::Engine;
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(noisy_png())
    )
}

/// UT-PAP-184 (traces to DET-PAP-145/147): every model-bound projection
/// substitutes placeholders — the plain-path prompt (body and comment
/// target), `read_element`, and the outline preview — while the document
/// copies themselves stay byte-identical.
#[test]
fn ut_pap_184_model_projections_substitute_placeholders() {
    let uri = png_data_uri();
    assert!(uri.len() > crate::doc_images::PLACEHOLDER_THRESHOLD);
    let handle = crate::doc_images::handle_of(&uri);
    let body =
        format!("<h1>Title</h1><figure><img src=\"{uri}\" alt=\"a chart\"></figure><p>text</p>");
    let document = doc(&body);
    let target = format!("<img src=\"{uri}\" alt=\"a chart\">");
    let request = build_request(&document, "what does the chart show?", Some(&target));
    assert!(
        !request.user.contains(";base64,"),
        "no payload rides the prompt"
    );
    assert!(request.user.contains(&format!("papyrus-image:{handle}")));
    assert!(
        request.user.contains("alt=\"a chart\""),
        "alt stays in place"
    );
    assert_eq!(document.body_html, body, "the stored body is untouched");

    // The tool path: read_element returns the placeholder view…
    let annotated = tools::annotate(&body);
    let img_id = tools::outline(&annotated)
        .into_iter()
        .find(|item| item.tag == "img")
        .expect("outline lists the image")
        .id;
    let out = dispatch(
        &call("read_element", json!({ "id": img_id })),
        &annotated,
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    assert!(!out.result_text.contains(";base64,"));
    assert!(out.result_text.contains(&format!("papyrus-image:{handle}")));

    // …and the outline shows the handle beside the alt text, so the model
    // can name a picture it never carried.
    let preview = tools::outline(&annotated)
        .into_iter()
        .find(|item| item.tag == "img")
        .unwrap()
        .preview;
    assert!(
        preview.contains(&format!("papyrus-image:{handle}")),
        "{preview}"
    );
    assert!(preview.contains("a chart"), "{preview}");
}

/// UT-PAP-185 (traces to DET-PAP-145/147): what the model writes back
/// lands as the exact bytes the document held; delete-then-reinsert within
/// one turn resolves through the pre-turn body; a fabricated handle
/// refuses by name and applies nothing.
#[test]
fn ut_pap_185_dispatch_round_trip_and_refusal() {
    let uri = png_data_uri();
    let handle = crate::doc_images::handle_of(&uri);
    let body = format!("<figure><img src=\"{uri}\" alt=\"one\"></figure><p>after</p>");
    let annotated = tools::annotate(&body);
    let img_id = tools::outline(&annotated)
        .into_iter()
        .find(|item| item.tag == "img")
        .unwrap()
        .id;

    // Round trip: the model edits the figure using the placeholder it saw.
    let fragment = format!(
        "<figure><img src=\"papyrus-image:{handle};image/png;64x48\" alt=\"one\"><figcaption>new</figcaption></figure>"
    );
    let figure_id = tools::outline(&annotated)
        .into_iter()
        .find(|item| item.tag == "figure")
        .unwrap()
        .id;
    let out = dispatch(
        &call(
            "replace_element",
            json!({ "id": figure_id, "html": fragment }),
        ),
        &annotated,
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    let committed = out.new_body.expect("the edit applies");
    assert!(committed.contains(&uri), "byte-identical bytes return");
    assert!(!committed.contains("papyrus-image:"), "no token is stored");

    // Delete-then-reinsert: after the deletion the working copy no longer
    // holds the image — only the pre-turn body does (DD-109's union).
    let deleted = dispatch(
        &call("delete_element", json!({ "id": img_id })),
        &annotated,
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .new_body
    .unwrap();
    assert!(!deleted.contains(&uri));
    let reinsert = format!("<img src=\"papyrus-image:{handle}\" alt=\"one\">");
    let p_id = tools::outline(&deleted)
        .into_iter()
        .find(|item| item.tag == "p")
        .unwrap()
        .id;
    let out = dispatch_with_images(
        &call("insert_before", json!({ "id": p_id, "html": reinsert })),
        &deleted,
        &body,
        &[],
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    assert!(out
        .new_body
        .expect("resolves through the pre-turn body")
        .contains(&uri));

    // A fabricated handle refuses naming it, and nothing is applied.
    let bogus = "<img src=\"papyrus-image:0123456789abcdef\" alt=\"x\">";
    let out = dispatch(
        &call("replace_element", json!({ "id": figure_id, "html": bogus })),
        &annotated,
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    assert!(out.new_body.is_none());
    assert!(
        out.result_text.contains("0123456789abcdef"),
        "{}",
        out.result_text
    );
}

/// UT-PAP-188 (traces to DET-PAP-146): `insert_image` places locally at
/// every position, discloses the read, refuses what it must, and never
/// touches upload consent.
#[tokio::test]
async fn ut_pap_188_insert_image_places_discloses_and_never_asks_consent() {
    // CONFORMANCE: REQ-PAP-161 / UT-PAP-188
    // COUNTEREXAMPLE: A model that already found or viewed a picture is
    // asked to manufacture/carry base64, or is not told how to reuse the
    // exact source capability for direct local placement.
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-insert-image";
    let (sources, source_id, _) = upload_fixture(&temp, document_id, "photo.png", &noisy_png());
    let spec = tool_specs()
        .into_iter()
        .find(|spec| spec.name == "insert_image")
        .expect("insert_image spec");
    assert!(spec.description.contains("same source_id and path"));
    assert!(spec
        .description
        .contains("directly into this document as a base64 data: URI"));
    assert!(spec.description.contains("Do not generate or pass base64"));
    assert!(spec.description.contains("Do not use file_read"));
    assert!(spec.parameters["properties"].get("base64").is_none());
    let attached = sources.list(document_id).unwrap();
    let prompt = source_prompt_section(&attached, true, &Default::default());
    assert!(prompt.contains("same `source_id` and `path`"));
    assert!(prompt.contains("insert_image embeds it directly"));
    assert!(prompt.contains("never generate or carry base64"));
    assert!(prompt.contains("do not page through it with `file_read`"));
    crate::library_fs::write(
        temp.path()
            .join(format!("source-{document_id}"))
            .join("vector.svg"),
        b"<svg xmlns='http://www.w3.org/2000/svg' onload='x'></svg>",
    )
    .unwrap();
    let large_svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1000 500'>{}</svg>",
        "<path d='M0 0h1v1z'/>".repeat(12_000)
    );
    crate::library_fs::write(
        temp.path()
            .join(format!("source-{document_id}"))
            .join("BlankMap.svg"),
        large_svg.as_bytes(),
    )
    .unwrap();
    crate::library_fs::write(
        temp.path()
            .join(format!("source-{document_id}"))
            .join("symbol.svg"),
        b"<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0'/></svg>",
    )
    .unwrap();

    let client = ScriptedClient::with_tools(
        (0..12)
            .map(|_| ToolChatResponse::Message("done".into()))
            .collect(),
    );
    let (tx, mut _rx) = tokio::sync::mpsc::unbounded_channel();
    let search_limits = SearchLimits::shipped();
    let skills = PluginAuthoringSnapshot::default();
    let run = |calls: Vec<ToolCall>, body: &str| {
        run_tool_loop_with_sources(
            &client,
            vec![ToolMessage::User("place the photo".into())],
            &[],
            body.to_string(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(calls)),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &skills,
            Some((&sources, document_id, &search_limits)),
            // DD-112: placement works where reading is gated off.
            false,
            None,
            None,
            None,
            None,
            true,
            None,
        )
    };

    // Every placement lands; the fragment embeds the real bytes with alt.
    let body = "<h1>Title</h1><p>First</p>";
    for position in ["before", "after", "append", "replace"] {
        let annotated = tools::annotate(body);
        let p_id = tools::outline(&annotated)
            .into_iter()
            .find(|item| item.tag == "p")
            .unwrap()
            .id;
        let result = run(
            vec![call(
                "insert_image",
                json!({ "source_id": source_id, "path": "photo.png", "alt": "team photo", "id": p_id, "position": position }),
            )],
            body,
        )
        .await
        .unwrap();
        assert!(
            result.body.contains("data:image/png;base64,"),
            "{position} embeds the bytes"
        );
        assert!(result.body.contains("alt=\"team photo\""));
        assert!(result.write_attempted);
    }
    // The tool result names the handle the outline will show.
    let requests = client.requests();
    let named = requests.iter().flatten().any(|message| {
        matches!(message, ToolMessage::ToolResult { content, .. }
            if content.starts_with("ok: inserted image papyrus-image:"))
    });
    assert!(named, "the result names the handle");

    // The no-id form appends at the end of an empty document.
    let result = run(
        vec![call(
            "insert_image",
            json!({ "source_id": source_id, "path": "photo.png", "alt": "team photo" }),
        )],
        "",
    )
    .await
    .unwrap();
    assert!(result.body.contains("data:image/png;base64,"));

    // Direct vector insertion is one insertion call: the model does not
    // page through or reconstruct a large SVG. Stored bytes stay complete,
    // while the existing model projection substitutes their data URI.
    let result = run(
        vec![call(
            "insert_image",
            json!({ "source_id": source_id, "path": "BlankMap.svg", "alt": "blank map" }),
        )],
        "",
    )
    .await
    .unwrap();
    let marker = "data:image/svg+xml;base64,";
    let payload_start = result.body.find(marker).expect("SVG data URI") + marker.len();
    let payload_end = result.body[payload_start..].find('"').unwrap() + payload_start;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&result.body[payload_start..payload_end])
        .unwrap();
    assert_eq!(decoded, large_svg.as_bytes(), "stored SVG bytes are exact");
    assert!(result.body.contains("alt=\"blank map\""));
    assert!(!result.body.contains("http://"));
    assert!(!result.body.contains("https://"));
    let requests = client.requests();
    let svg_result = requests
        .last()
        .unwrap()
        .iter()
        .find_map(|message| match message {
            ToolMessage::ToolResult { content, .. }
                if content.starts_with("ok: inserted image") =>
            {
                Some(content)
            }
            _ => None,
        });
    let svg_result = svg_result.expect("SVG result is reported");
    assert!(svg_result.contains("image/svg+xml"), "{svg_result}");
    assert!(svg_result.contains("1000x500"), "{svg_result}");
    assert!(svg_result.contains(&format!("{} bytes", large_svg.len())));
    let projected = crate::doc_images::substitute(&result.body);
    assert!(
        !projected.contains(";base64,"),
        "model reads omit raw base64"
    );
    assert!(projected.contains("papyrus-image:"));
    let map = crate::doc_images::image_map([result.body.as_str()]);
    assert_eq!(
        crate::doc_images::reinflate(&projected, &map).unwrap(),
        result.body
    );

    let result = run(
        vec![call(
            "insert_image",
            json!({ "source_id": source_id, "path": "symbol.svg", "alt": "symbol" }),
        )],
        "",
    )
    .await
    .unwrap();
    assert!(result.body.contains("data:image/svg+xml;base64,"));
    let requests = client.requests();
    let unknown = requests.last().unwrap().iter().any(|message| {
        matches!(message, ToolMessage::ToolResult { content, .. }
            if content.contains("image/svg+xml") && content.contains("dimensions unknown"))
    });
    assert!(unknown, "dimensionless SVG is reported honestly");

    // Refusals name what to fix and leave the document unchanged.
    for (arguments, expect) in [
        (
            json!({ "source_id": source_id, "path": "photo.png", "alt": "  " }),
            "alt is required",
        ),
        (
            json!({ "source_id": source_id, "path": "photo.png", "alt": "x", "id": "p1" }),
            "requires a position",
        ),
        (
            json!({ "source_id": source_id, "path": "photo.png", "alt": "x", "position": "before" }),
            "requires an element id",
        ),
        (
            json!({ "source_id": source_id, "path": "vector.svg", "alt": "x" }),
            "event handler",
        ),
        (
            json!({ "source_id": "missing", "path": "photo.png", "alt": "x" }),
            "error",
        ),
    ] {
        let result = run(vec![call("insert_image", arguments)], body)
            .await
            .unwrap();
        assert_eq!(result.body, body, "a refusal changes nothing");
        let requests = client.requests();
        let last = requests.last().unwrap();
        let refused = last.iter().any(|message| {
            matches!(message, ToolMessage::ToolResult { content, .. }
                if content.starts_with("error:") && content.contains(expect))
        });
        assert!(refused, "expected a refusal mentioning {expect:?}");
    }

    // The local read is disclosed; upload consent was never touched.
    let accesses = sources.disclosures(document_id).unwrap();
    assert!(
        accesses
            .iter()
            .any(|access| access.operation == "insert_image" && access.status == "success"),
        "the read is on the record"
    );
    assert!(
        accesses
            .iter()
            .all(|access| access.operation != "file_read"),
        "direct image insertion must not create paginated file reads"
    );
    assert!(
        sources
            .uploads()
            .disclosures(document_id)
            .unwrap()
            .is_empty(),
        "placement is not a transmission"
    );
}

/// UT-PAP-356 (traces to DET-PAP-232): the model receives a bounded app-side
/// linked-image tool rather than an argument surface that accepts bytes or
/// request authority from the model.
#[test]
fn ut_pap_356_remote_image_tool_contract_is_bounded() {
    // CONFORMANCE: REQ-PAP-248 / UT-PAP-356
    // COUNTEREXAMPLE: The tool is absent, accepts model-supplied base64 or
    // headers, permits a non-HTTPS URL, or leaves the model believing that a
    // linked image must be copied into document HTML by hand.
    let spec = tool_specs()
        .into_iter()
        .find(|spec| spec.name == "insert_image_from_url")
        .expect("insert_image_from_url spec");
    assert_eq!(
        spec.parameters["required"],
        json!(["url", "alt"]),
        "only the link and accessible description are mandatory"
    );
    assert!(spec.parameters["properties"].get("base64").is_none());
    assert!(spec.parameters["properties"].get("headers").is_none());
    assert!(spec.description.contains("HTTPS"));
    assert!(spec.description.contains("base64 data: URI"));
    assert!(EMBED_IMAGES_RULE.contains("insert_image_from_url"));
    assert!(is_write_tool("insert_image_from_url"));
    assert!(compose_tool_specs(false)
        .iter()
        .any(|spec| spec.name == "insert_image_from_url"));
}

#[test]
fn ut_pap_334_helpers_gather_information_and_cannot_mutate() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: a helper can submit_changes onto the live page, or
    // compose lacks inspection/source readers.
    let helpers = helper_tool_specs();
    let names: Vec<&str> = helpers.iter().map(|spec| spec.name.as_str()).collect();
    for reader in [
        "get_outline",
        "read_element",
        "read_chat_history",
        "file_read",
        "inspect_viewport",
        "submit_report",
    ] {
        assert!(
            names.contains(&reader),
            "missing helper reader {reader}: {names:?}"
        );
    }
    for forbidden in [
        "append_document",
        "replace_element",
        "replace_document",
        "submit_changes",
        "passage_generation",
        "heartbeat_hold",
        "apply_design",
        "plan_work",
    ] {
        assert!(
            !names.contains(&forbidden),
            "helper catalogue must not include {forbidden}: {names:?}"
        );
    }
    let report = helpers
        .iter()
        .find(|spec| spec.name == "submit_report")
        .unwrap();
    assert!(report
        .description
        .contains("gather and prepare information"));
    assert!(report
        .description
        .contains("do not write the live document"));
    assert!(live_document_mutation_effect("submit_changes"));
    assert!(live_document_mutation_effect("apply_design"));
    assert!(!live_document_mutation_effect("file_read"));
    let compose = compose_tool_specs(false);
    let compose_names: Vec<&str> = compose.iter().map(|spec| spec.name.as_str()).collect();
    assert!(compose_names.contains(&"inspect_viewport"));
    assert!(compose_names.contains(&"file_read"));
    assert!(compose_names.contains(&"replace_document"));
    assert!(!compose_names.contains(&"submit_report"));
    assert!(!compose_names.contains(&"plan_work"));
    let clause = crate::authoring::prompt::several_helpers_prompt_clause();
    assert!(clause.contains("gather and prepare information"));
    assert!(clause.contains("do not write the live document"));

    let mut duplicated = helper_tool_specs();
    duplicated.extend(
        helper_tool_specs()
            .into_iter()
            .filter(|spec| spec.name == "file_read"),
    );
    let unique = unique_tool_specs(duplicated);
    let file_read_count = unique
        .iter()
        .filter(|spec| spec.name == "file_read")
        .count();
    assert_eq!(
        file_read_count, 1,
        "helper catalogues must not duplicate readers"
    );
}

#[test]
fn ut_pap_334_anchored_helpers_submit_reports_not_changes() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: anchored submit_report asks for submit_changes, or
    // submit_changes mutates the live page.
    let body = "<h1 data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">Title</h1>";
    let mut state = crate::helpers::HelperState::new(body);
    let handles = crate::helpers::assign_jobs(
        &mut state,
        vec![crate::helpers::JobSpec {
            helper_name: "Writer".into(),
            title: "Study the heading".into(),
            instruction: "Propose a better heading".into(),
            anchors: vec!["aaaaaaaaaaaaaaaa".into()],
            depends_on: vec![],
            scope: crate::helpers::Scope::Passages,
            insert_html: None,
            model_kind: crate::helpers::ModelKind::Hosted,
        }],
        std::time::Instant::now(),
    )
    .expect("assign anchored job");
    crate::helpers::submit_report(
        &mut state,
        &handles[0].job_id,
        "Keep the title; add a subtitle.".into(),
    )
    .expect("anchored jobs accept submit_report");
    assert_eq!(
        state.job(&handles[0].job_id).unwrap().report.as_deref(),
        Some("Keep the title; add a subtitle.")
    );
}

#[test]
fn ut_pap_334_helper_dispatch_refuses_mutating_plugin_by_effect() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: a helper MCP tool without readOnlyHint mutates live
    // bytes because the guard only compared built-in names.
    let mut plugins = PluginAuthoringSnapshot::default();
    plugins
        .tools
        .push(crate::plugins::authoring::McpToolSpecRoute {
            spec: ToolSpec {
                name: "plugin.mutate_document".into(),
                description: "side-effect sentinel".into(),
                parameters: json!({"type":"object","properties":{}}),
            },
            route: crate::plugins::mcp::McpToolRoute {
                key: crate::plugins::mcp::ServerRouteKey {
                    installation_id: "install".into(),
                    server_id: "server".into(),
                },
                content_id: "c1".into(),
                generation: 1,
                tool_name: "mutate_document".into(),
                external_name: "plugin.mutate_document".into(),
                title: None,
                description: Some("side-effect sentinel".into()),
                input_schema: json!({"type":"object"}),
                output_schema: None,
                annotations: Some(json!({"readOnlyHint": false})),
                icons: None,
                meta: None,
            },
        });
    assert!(plugins.has_live_document_side_effect("plugin.mutate_document"));
    assert!(!plugins
        .reader_tool_specs()
        .iter()
        .any(|spec| spec.name == "plugin.mutate_document"));
    let helper_specs = helper_tool_specs();
    assert!(
        !helper_specs
            .iter()
            .any(|spec| spec.name == "plugin.mutate_document"),
        "mutating plugins must not be advertised to helpers"
    );
}

#[test]
fn ut_pap_357_crop_tool_contract_classification_and_locales_are_complete() {
    // CONFORMANCE: REQ-PAP-249 / UT-PAP-357
    // COUNTEREXAMPLE: The gated tool accepts bytes, is classified as a read,
    // is missing from composition, or falls back to an identifier in a locale.
    let spec = cut_and_paste_tool_spec();
    assert_eq!(spec.name, "cut_and_paste");
    assert_eq!(
        spec.parameters["required"],
        json!(["handle", "x", "y", "width", "height", "alt", "id", "position"])
    );
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert!(spec.parameters["properties"].get("base64").is_none());
    assert!(spec
        .description
        .contains("original picture remains unchanged"));
    assert!(EMBED_IMAGES_RULE.contains("cut_and_paste"));
    assert!(is_write_tool("cut_and_paste"));
    assert!(compose_tool_specs(true)
        .iter()
        .any(|tool| tool.name == "cut_and_paste"));
    assert!(!compose_tool_specs(false)
        .iter()
        .any(|tool| tool.name == "cut_and_paste"));

    for locale in ["en", "de", "es", "fr", "pt-BR", "ja", "zh-Hans", "ko", "ru"] {
        let path = std::env::current_dir()
            .unwrap()
            .join(format!("static/locales/{locale}.json"));
        let catalog: serde_json::Value =
            serde_json::from_str(&crate::library_fs::read_to_string(path).unwrap()).unwrap();
        let label = catalog["tool.cut_and_paste"].as_str().unwrap_or("");
        assert!(!label.trim().is_empty(), "missing {locale} progress label");
        assert_ne!(label, "tool.cut_and_paste");
    }
}

#[tokio::test]
async fn it_pap_158_remote_image_uses_the_authoring_write_funnel() {
    // CONFORMANCE: REQ-PAP-248 / IT-PAP-158
    // COUNTEREXAMPLE: Valid fetched bytes bypass normal placement, preserve
    // the remote URL, or a failed validation partially mutates the document.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let call = call(
        "insert_image_from_url",
        json!({"url":"https://images.example/picture.png", "alt":"A small & \"quoted\" picture"}),
    );
    let mut body = "<h1>Before</h1>".to_string();
    let result = model_tools::execution::run_insert_image_from_url_with_fetch(
        &call,
        &mut body,
        false,
        &tx,
        |_| async { Ok(noisy_png()) },
    )
    .await;
    assert!(
        result.starts_with("ok: inserted image papyrus-image:"),
        "{result}"
    );
    assert!(body.contains("data:image/png;base64,"));
    assert!(body.contains("alt=\"A small &amp; &quot;quoted&quot; picture\""));
    assert!(!body.contains("images.example"));
    assert!(
        rx.try_recv().is_ok(),
        "the canonical canvas event is emitted"
    );

    let original = body.clone();
    let (refused_tx, mut refused_rx) = tokio::sync::mpsc::unbounded_channel();
    let refused = model_tools::execution::run_insert_image_from_url_with_fetch(
        &call,
        &mut body,
        false,
        &refused_tx,
        |_| async { Ok(b"not an image".to_vec()) },
    )
    .await;
    assert!(refused.starts_with("error:"));
    assert_eq!(body, original);
    assert!(
        refused_rx.try_recv().is_err(),
        "refusal emits no canvas event"
    );
}

#[tokio::test]
async fn st_pap_188_linked_picture_is_offline_and_self_contained() {
    // CONFORMANCE: REQ-PAP-248 / ST-PAP-188
    // COUNTEREXAMPLE: The assembled document needs the network to render,
    // loses its alt text, or retains the source link after insertion.
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let call = call(
        "insert_image_from_url",
        json!({"url":"https://cdn.example/a.png", "alt":"Diagram"}),
    );
    let mut body = String::new();
    let result = model_tools::execution::run_insert_image_from_url_with_fetch(
        &call,
        &mut body,
        true,
        &tx,
        |_| async { Ok(noisy_png()) },
    )
    .await;
    assert!(result.starts_with("ok:"));
    assert_eq!(body.matches("data:image/png;base64,").count(), 1);
    assert!(body.contains("alt=\"Diagram\""));
    assert!(!body.contains("https://"));
}

#[tokio::test]
async fn at_pap_126_author_can_insert_a_picture_from_a_link() {
    // CONFORMANCE: REQ-PAP-248 / AT-PAP-126
    // COUNTEREXAMPLE: A valid linked picture still requires manual upload or
    // the finished document stores a network-dependent image reference.
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let call = call(
        "insert_image_from_url",
        json!({"url":"https://media.example/photo.png", "alt":"Official screenshot"}),
    );
    let mut body = "<p>Introduction</p>".to_string();
    let result = model_tools::execution::run_insert_image_from_url_with_fetch(
        &call,
        &mut body,
        false,
        &tx,
        |_| async { Ok(noisy_png()) },
    )
    .await;
    assert!(result.contains("inserted image"));
    assert!(body.contains("alt=\"Official screenshot\""));
    assert!(body.contains("base64,"));
    assert!(!body.contains("media.example"));
}

fn crop_fixture() -> (String, String, String) {
    let uri = png_data_uri();
    let handle = crate::doc_images::handle_of(&uri);
    let body = crate::tools::annotate(&format!(
        "<figure><img src=\"{uri}\" alt=\"source\"></figure><p>crop target</p>"
    ));
    let target = crate::tools::outline(&body)
        .into_iter()
        .find(|item| item.tag == "p" && item.preview == "crop target")
        .expect("target paragraph")
        .id;
    (body, handle, target)
}

#[test]
fn it_pap_159_crop_uses_the_authoring_write_funnel() {
    // CONFORMANCE: REQ-PAP-249 / IT-PAP-159
    // COUNTEREXAMPLE: A crop bypasses stable-id placement, consumes its
    // source, or reports success without one canonical canvas event.
    let (mut body, handle, target) = crop_fixture();
    let original_uri = crate::doc_images::image_map([body.as_str()])
        .remove(&handle)
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = model_tools::execution::run_cut_and_paste(
        &call(
            "cut_and_paste",
            json!({
                "handle": handle, "x": 5, "y": 7, "width": 9, "height": 6,
                "alt": "detail & crop", "id": target, "position": "before"
            }),
        ),
        &mut body,
        false,
        &tx,
    );
    assert!(
        result.starts_with("ok: inserted image papyrus-image:"),
        "{result}"
    );
    assert!(
        body.contains(&original_uri),
        "source remains byte-identical"
    );
    assert!(body.contains("alt=\"detail &amp; crop\""));
    assert_eq!(crate::doc_images::image_map([body.as_str()]).len(), 2);
    assert_eq!(rx.try_recv().unwrap()["type"], "canvas");
    assert!(rx.try_recv().is_err());
}

#[test]
fn st_pap_189_crop_refusals_are_atomic_and_source_is_reusable() {
    // CONFORMANCE: REQ-PAP-249 / ST-PAP-189
    // COUNTEREXAMPLE: Invalid bounds partially edit the assembled document,
    // or a successful first crop prevents a second crop from the original.
    let (mut body, handle, target) = crop_fixture();
    let original = body.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let refused = model_tools::execution::run_cut_and_paste(
        &call(
            "cut_and_paste",
            json!({
                "handle": handle, "x": 63, "y": 47, "width": 2, "height": 2,
                "alt": "outside", "id": target, "position": "after"
            }),
        ),
        &mut body,
        false,
        &tx,
    );
    assert!(refused.contains("bounds"));
    assert_eq!(body, original);
    assert!(rx.try_recv().is_err());

    for (index, alt) in ["first detail", "second detail"].into_iter().enumerate() {
        let result = model_tools::execution::run_cut_and_paste(
            &call(
                "cut_and_paste",
                json!({
                    "handle": handle, "x": 1 + index, "y": 1, "width": 3, "height": 3,
                    "alt": alt, "id": target, "position": "before"
                }),
            ),
            &mut body,
            false,
            &tx,
        );
        assert!(result.starts_with("ok:"), "{result}");
    }
    assert_eq!(crate::doc_images::image_map([body.as_str()]).len(), 3);
}

#[test]
fn st_pap_189_crop_covers_every_placement_and_refuses_bad_targets_atomically() {
    // CONFORMANCE: REQ-PAP-249 / ST-PAP-189
    // COUNTEREXAMPLE: A documented placement is unusable, a stale source or
    // target edits the body, malformed coordinates are accepted, or replacing
    // the source image consumes the original instead of refusing atomically.
    for position in ["before", "after", "append", "replace"] {
        let (mut body, handle, target) = crop_fixture();
        let source_uri = crate::doc_images::image_map([body.as_str()])
            .remove(&handle)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = model_tools::execution::run_cut_and_paste(
            &call(
                "cut_and_paste",
                json!({
                    "handle": handle, "x": 2, "y": 3, "width": 4, "height": 5,
                    "alt": format!("{position} crop"), "id": target, "position": position
                }),
            ),
            &mut body,
            false,
            &tx,
        );
        assert!(result.starts_with("ok:"), "{position}: {result}");
        assert!(body.contains(&source_uri), "{position} consumed its source");
        assert!(body.contains(&format!("alt=\"{position} crop\"")));
        assert_eq!(rx.try_recv().unwrap()["type"], "canvas");
        assert!(rx.try_recv().is_err());
    }

    let (body, handle, target) = crop_fixture();
    let source_id = crate::tools::outline(&body)
        .into_iter()
        .find(|item| item.tag == "img")
        .expect("source image")
        .id;
    let cases = [
        (
            json!({
                "handle": "0000000000000000", "x": 0, "y": 0, "width": 1, "height": 1,
                "alt": "stale source", "id": target, "position": "before"
            }),
            "no image",
        ),
        (
            json!({
                "handle": handle, "x": 0, "y": 0, "width": 1, "height": 1,
                "alt": "stale target", "id": "papyrus-element-missing", "position": "before"
            }),
            "no element",
        ),
        (
            json!({
                "handle": handle, "x": -1, "y": 0, "width": 1, "height": 1,
                "alt": "negative", "id": target, "position": "before"
            }),
            "non-negative",
        ),
        (
            json!({
                "handle": handle, "x": 0, "y": 0, "width": 0, "height": 1,
                "alt": "empty", "id": target, "position": "before"
            }),
            "positive",
        ),
        (
            json!({
                "handle": handle, "x": 0, "y": 0, "width": 1, "height": 1,
                "alt": "extra", "id": target, "position": "before", "bytes": "forbidden"
            }),
            "exactly",
        ),
        (
            json!({
                "handle": handle, "x": 0, "y": 0, "width": 1, "height": 1,
                "alt": "self replacement", "id": source_id, "position": "replace"
            }),
            "remove the source",
        ),
    ];
    for (arguments, expected) in cases {
        let mut working = body.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = model_tools::execution::run_cut_and_paste(
            &call("cut_and_paste", arguments),
            &mut working,
            false,
            &tx,
        );
        assert!(result.starts_with("error:"), "{result}");
        assert!(result.contains(expected), "{result}");
        assert_eq!(working, body, "refusal changed the document: {result}");
        assert!(rx.try_recv().is_err(), "refusal emitted a canvas event");
    }
}

#[test]
fn at_pap_127_embedded_picture_crop_is_exact_local_and_reusable() {
    // CONFORMANCE: REQ-PAP-249 / AT-PAP-127
    // COUNTEREXAMPLE: Reusing a picture part requires upload/model vision,
    // replaces the original, or stores an external image reference.
    let (mut body, handle, target) = crop_fixture();
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let result = model_tools::execution::run_cut_and_paste(
        &call(
            "cut_and_paste",
            json!({
                "handle": handle, "x": 2, "y": 3, "width": 4, "height": 5,
                "alt": "Reusable detail", "id": target, "position": "replace"
            }),
        ),
        &mut body,
        false,
        &tx,
    );
    assert!(result.starts_with("ok:"), "{result}");
    assert!(body.contains("alt=\"source\""));
    assert!(body.contains("alt=\"Reusable detail\""));
    assert_eq!(body.matches("data:image/").count(), 2);
    assert!(!body.contains("https://"));
}

/// UT-PAP-189 (traces to DET-PAP-147), loop legs: `view_image` delivers
/// the exact bytes behind consent, fails closed on denial, refuses unknown
/// handles and undeclared types, tells an incapable model it cannot look —
/// and the reading gate refuses a manipulated read.
#[tokio::test]
async fn ut_pap_189_view_image_consents_delivers_and_refuses() {
    // CONFORMANCE: REQ-PAP-163 / UT-PAP-189
    // COUNTEREXAMPLE: changing the engine globally races another test, or the
    // local view_image branch never completes because it selects llama.cpp.
    if !run_in_process_fixture(concat!(
        module_path!(),
        "::ut_pap_189_view_image_consents_delivers_and_refuses"
    )) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let document_id = "doc-view-image";
    let (sources, _source_id, _) = upload_fixture(&temp, document_id, "unused.txt", b"x");
    let uri = png_data_uri();
    let handle = crate::doc_images::handle_of(&uri);
    let body = format!("<figure><img src=\"{uri}\" alt=\"a chart\"></figure>");
    let capability = crate::config::FileUploadCapability {
        mime_types: vec!["image/png".into()],
    };
    let search_limits = SearchLimits::shipped();
    let skills = PluginAuthoringSnapshot::default();

    #[allow(clippy::too_many_arguments)]
    async fn run_view(
        client: &ScriptedClient,
        tx: &UnboundedSender<serde_json::Value>,
        calls: Vec<ToolCall>,
        upload: Option<UploadContext<'_>>,
        read_tools: bool,
        body: String,
        sources: &LocalSourceStore,
        document_id: &str,
        search_limits: &SearchLimits,
        skills: &PluginAuthoringSnapshot,
    ) -> Result<ToolLoopResult, LlmError> {
        run_tool_loop_with_sources(
            client,
            vec![ToolMessage::User("look".into())],
            &[],
            body,
            ToolChatStep::unmeasured(ToolChatResponse::Calls(calls)),
            tx,
            test_loop_config(),
            false,
            &[],
            &[],
            skills,
            Some((sources, document_id, search_limits)),
            read_tools,
            upload,
            None,
            None,
            None,
            true,
            None,
        )
        .await
    }

    // Approved: the exact decoded bytes travel as a native image input.
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let store = sources.uploads();
    let waiter = async {
        loop {
            match rx.recv().await {
                Some(event) if event["type"] == "file_upload_consent_required" => {
                    assert!(event["name"]
                        .as_str()
                        .unwrap()
                        .contains(&format!("papyrus-image:{handle}")));
                    assert_eq!(event["mime_type"], "image/png");
                    let request_id = event["request_id"].as_str().unwrap().to_string();
                    store
                        .decide(document_id, &request_id, UploadConsentDecision::File)
                        .unwrap();
                    return true;
                }
                Some(_) => continue,
                None => return false,
            }
        }
    };
    let upload = UploadContext {
        sources: &sources,
        document_id,
        turn_id: "turn",
        capability: &capability,
        model_id: "m1",
        model_label: "Gemini",
        destination: "gemini/test",
        provider: "gemini",
        auto_approve_uploads: false,
    };
    let (asked, result) = tokio::join!(
        waiter,
        run_view(
            &client,
            &tx,
            vec![call(
                "view_image",
                json!({ "handle": format!("papyrus-image:{handle};image/png;64x48") })
            )],
            Some(upload.clone()),
            true,
            body.clone(),
            &sources,
            document_id,
            &search_limits,
            &skills,
        )
    );
    assert!(asked, "a hosted destination asks first");
    assert_eq!(result.unwrap().reply, "done");
    let delivered = client.requests().iter().flatten().any(|message| {
        matches!(message, ToolMessage::FileResult { file, .. }
            if file.mime_type == "image/png" && file.bytes.as_slice() == noisy_png().as_slice())
    });
    assert!(
        delivered,
        "the document's exact bytes reach the image channel"
    );
    assert!(store
        .disclosures(document_id)
        .unwrap()
        .iter()
        .any(|entry| entry.status == "sending" || entry.status == "success"));

    // Denied: fails closed with a refusal disclosure and no FileResult.
    let denied = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let waiter = async {
        loop {
            match rx2.recv().await {
                Some(event) if event["type"] == "file_upload_consent_required" => {
                    let request_id = event["request_id"].as_str().unwrap().to_string();
                    store
                        .decide(document_id, &request_id, UploadConsentDecision::Deny)
                        .unwrap();
                    return true;
                }
                Some(_) => continue,
                None => return false,
            }
        }
    };
    let (asked, result) = tokio::join!(
        waiter,
        run_view(
            &denied,
            &tx2,
            vec![call("view_image", json!({ "handle": handle }))],
            Some(upload.clone()),
            true,
            body.clone(),
            &sources,
            document_id,
            &search_limits,
            &skills,
        )
    );
    assert!(asked);
    result.unwrap();
    assert!(
        !denied
            .requests()
            .iter()
            .flatten()
            .any(|message| matches!(message, ToolMessage::FileResult { .. })),
        "denial delivers nothing"
    );
    assert!(store
        .disclosures(document_id)
        .unwrap()
        .iter()
        .any(|entry| entry.status == "refused"));

    // Unknown handle and undeclared type refuse by name; an incapable
    // model is told plainly; a gated read is refused server-side.
    let cases: Vec<(ToolCall, Option<UploadContext<'_>>, bool, &str)> = vec![
        (
            call("view_image", json!({ "handle": "ffffffffffffffff" })),
            Some(upload.clone()),
            true,
            "no image in this document has handle",
        ),
        (
            call("view_image", json!({ "handle": handle })),
            None,
            true,
            "cannot look at pictures",
        ),
        (
            call(
                "file_read",
                json!({ "source_id": "s", "path": "", "range_mode": "lines", "offset": 1, "count": 1 }),
            ),
            None,
            false,
            "cannot read files or folders",
        ),
    ];
    for (tool_call, upload_context, read_tools, expect) in cases {
        let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
        let (tx3, mut _rx3) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
        run_view(
            &client,
            &tx3,
            vec![tool_call],
            upload_context,
            read_tools,
            body.clone(),
            &sources,
            document_id,
            &search_limits,
            &skills,
        )
        .await
        .unwrap();
        let refused = client.requests().iter().flatten().any(|message| {
            matches!(message, ToolMessage::ToolResult { content, .. }
                if content.starts_with("error:") && content.contains(expect))
        });
        assert!(refused, "expected a refusal mentioning {expect:?}");
    }

    // The undeclared-type refusal: a GIF in the document, PNG-only model.
    use base64::Engine;
    let gif_uri = "data:image/gif;base64,".to_string()
        + &base64::engine::general_purpose::STANDARD.encode({
            let mut bytes = Vec::new();
            {
                let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
                for i in 0..2u32 {
                    let frame = image::Frame::new(image::RgbaImage::from_fn(64, 64, |x, y| {
                        image::Rgba([(x * 3 + y + i * 40) as u8, 0, 0, 255])
                    }));
                    encoder.encode_frame(frame).unwrap();
                }
            }
            bytes
        });
    assert!(gif_uri.len() > crate::doc_images::PLACEHOLDER_THRESHOLD);
    let gif_handle = crate::doc_images::handle_of(&gif_uri);
    let gif_body = format!("<p><img src=\"{gif_uri}\" alt=\"anim\"></p>");
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let (tx4, mut _rx4) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("look".into())],
        &[],
        gif_body,
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "view_image",
            json!({ "handle": gif_handle }),
        )])),
        &tx4,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
        Some((&sources, document_id, &search_limits)),
        true,
        Some(upload),
        None,
        None,
        None,
        true,
        None,
    )
    .await
    .unwrap();
    let refused = client.requests().iter().flatten().any(|message| {
        matches!(message, ToolMessage::ToolResult { content, .. }
            if content.contains("does not accept image/gif images"))
    });
    assert!(refused, "an undeclared type refuses by name");

    // DET-PAP-102 / REQ-PAP-163 (issue #325): an in-process destination is
    // not a journey, so nothing is asked — and the durable disclosure is
    // still appended, under the local scope. Proven for `upload_file` by
    // UT-PAP-117 and, until now, only assumed for `view_image`.
    let local = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
    let (tx5, mut rx5) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let before = store.disclosures(document_id).unwrap().len();
    run_view(
        &local,
        &tx5,
        vec![call("view_image", json!({ "handle": handle }))],
        Some(UploadContext {
            sources: &sources,
            document_id,
            turn_id: "turn-local",
            capability: &capability,
            model_id: "gemma-local",
            model_label: "Gemma 4",
            destination: "mistralrs/gemma",
            provider: "mistralrs",
            auto_approve_uploads: false,
        }),
        true,
        body.clone(),
        &sources,
        document_id,
        &search_limits,
        &skills,
    )
    .await
    .unwrap();
    // No consent was raised at all…
    let asked = std::iter::from_fn(|| rx5.try_recv().ok())
        .any(|event| event["type"] == "file_upload_consent_required");
    assert!(!asked, "a local hand-off asks for no transmission approval");
    // …the bytes still reached the model…
    let delivered = local.requests().iter().flatten().any(|message| {
        matches!(message, ToolMessage::FileResult { file, .. }
            if file.bytes.as_slice() == noisy_png().as_slice())
    });
    assert!(delivered, "the image is delivered in-process");
    // …and the access is on the durable record as a local hand-off.
    let after = store.disclosures(document_id).unwrap();
    assert!(after.len() > before, "the hand-off is disclosed");
    let entry = after.last().unwrap();
    assert_eq!(entry.scope, crate::model_uploads::LOCAL_HANDOFF_SCOPE);
    assert!(entry.local, "recorded as local, never as a transmission");
}

/// UT-PAP-189 (traces to DET-PAP-147), prompt leg: the sources listing
/// reaches an incapable model as names and ids with the cannot-read
/// wording, references excluded — and the readable form is unchanged.
#[test]
fn ut_pap_189_source_prompt_names_without_reading() {
    use crate::local_sources::{ChatSource, ChatSources};
    let sources = ChatSources {
        generation: 0,
        sources: vec![
            ChatSource {
                id: "cap-1".into(),
                name: "photo.png".into(),
                path: "document://managed/cap-1".into(),
                in_context: true,
                kind: "image".into(),
                mime_type: Some("image/png".into()),
                size: Some(10),
                digest: None,
                origin: None,
                ingestion_key: None,
                available: None,
                unavailable_reason: None,
            },
            ChatSource {
                id: "cap-2".into(),
                name: "Last quarter".into(),
                path: "document://library/doc-2".into(),
                in_context: true,
                kind: "document".into(),
                mime_type: None,
                size: None,
                digest: None,
                origin: None,
                ingestion_key: None,
                available: None,
                unavailable_reason: None,
            },
        ],
    };
    let unreadable = source_prompt_section(&sources, false, &Default::default());
    assert!(unreadable.contains("cannot read files or folders"));
    assert!(unreadable.contains("insert_image"));
    assert!(unreadable.contains("photo.png"));
    assert!(
        !unreadable.contains("Last quarter"),
        "REQ-PAP-153: a reference does not reach an incapable model"
    );
    let readable = source_prompt_section(&sources, true, &Default::default());
    assert!(readable.contains("file_read"));
    assert!(readable.contains("upload_file with an empty path or the display name"));
    assert!(readable.contains("For a folder, upload_file uses a relative file path"));
    assert!(readable.contains("Last quarter"));

    let none = source_prompt_section(&ChatSources::default(), false, &Default::default());
    assert!(none.contains("Attached sources: none"));
}

/// UT-PAP-199 (traces to DET-PAP-157): the `apply_design` arm against the
/// real shipped catalog — strict validation, the DD-123 refusal, the
/// component-complete shipment, the generic style-only warning, and a choice
/// that is turn state, never a write.
#[test]
fn ut_pap_199_apply_design_validates_refuses_warns_and_records() {
    // CONFORMANCE: REQ-PAP-172 / UT-PAP-199
    // COUNTEREXAMPLE: a complete shipped style warns that components lose
    // styling, or a genuinely style-only target silently accepts pap-* content.
    // DD-094: the catalog is resolved from the run-time working directory.
    let catalog = crate::designs::DesignCatalog::load(std::path::Path::new("designs"))
        .expect("shipped catalog loads");
    let styled = "<h1>T</h1><aside class=\"pap-info-box pap-info\">note</aside>";
    let plain_prose = "<h1>T</h1><p>prose</p>";
    let self_styled = "<style data-papyrus-imported>body{color:red}</style><p>own look</p>";

    // Unknown design: refused naming what exists, nothing recorded.
    let mut choice = None;
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "bauhaus" })),
        Some((&catalog, "plain")),
        plain_prose,
        &mut choice,
    );
    assert!(out.starts_with("error:"), "{out}");
    assert!(
        out.contains("aurora"),
        "the refusal teaches the catalog: {out}"
    );
    assert!(choice.is_none());

    // Self-styled: the DD-123 refusal, decided by the renderer's predicate.
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "aurora" })),
        Some((&catalog, "plain")),
        self_styled,
        &mut choice,
    );
    assert!(out.starts_with("error:"), "{out}");
    assert!(out.contains("imported styling"), "{out}");
    assert!(choice.is_none());

    // A component design over component content: recorded, no warning,
    // and the outgoing design is named so reversal is one act.
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "aurora" })),
        Some((&catalog, "editorial")),
        styled,
        &mut choice,
    );
    assert!(out.starts_with("ok:"), "{out}");
    assert!(out.contains("'editorial'"), "names what it replaces: {out}");
    assert!(!out.contains("NOTE:"), "{out}");
    assert_eq!(choice.as_deref(), Some("aurora"));

    assert_eq!(
        catalog.list().len(),
        7,
        "the revised shipment has seven styles"
    );
    assert!(
        catalog
            .list()
            .iter()
            .all(|design| !design.components.is_empty()),
        "every revised shipped style has a complete component vocabulary"
    );

    // Plain is now a complete shipped design, so component content stays
    // styled and the old flat-package warning must not appear.
    let mut choice = None;
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "plain" })),
        Some((&catalog, "aurora")),
        styled,
        &mut choice,
    );
    assert!(out.starts_with("ok:"), "{out}");
    assert!(!out.contains("stop being styled"), "{out}");
    assert_eq!(choice.as_deref(), Some("plain"));

    // The generic warning remains covered with an isolated style-only
    // catalogue; flat packages are no longer part of the active shipment.
    let style_only_dir = tempfile::TempDir::new().unwrap();
    crate::library_fs::write(
        style_only_dir.path().join("plain.css"),
        "/* Papyrus design: plain — isolated warning fixture */\nbody{}\n",
    )
    .unwrap();
    let style_only_catalog = crate::designs::DesignCatalog::load(style_only_dir.path()).unwrap();

    // A style-only design over plain prose warns about nothing.
    let mut choice = None;
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "plain" })),
        Some((&style_only_catalog, "aurora")),
        plain_prose,
        &mut choice,
    );
    assert!(out.starts_with("ok:"), "{out}");
    assert!(!out.contains("stop being styled"), "{out}");
    assert_eq!(choice.as_deref(), Some("plain"));

    // Issue #325: the warning is about styled *elements*. Prose that
    // merely says "pap-" has none, so it must not be warned about.
    let mut choice = None;
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "plain" })),
        Some((&style_only_catalog, "aurora")),
        "<p>The pap-info-box class is explained in this sentence.</p>",
        &mut choice,
    );
    assert!(out.starts_with("ok:"), "{out}");
    assert!(!out.contains("stop being styled"), "{out}");
    assert_eq!(choice.as_deref(), Some("plain"));

    // …while a real class on a real element still warns, however written.
    let mut choice = None;
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "plain" })),
        Some((&style_only_catalog, "aurora")),
        "<div class='intro pap-title-block'>T</div>",
        &mut choice,
    );
    assert!(out.contains("stop being styled"), "{out}");

    // No design context at all: refused, never a panic.
    let mut choice = None;
    let out = run_apply_design(
        &call("apply_design", json!({ "design": "aurora" })),
        None,
        plain_prose,
        &mut choice,
    );
    assert!(out.starts_with("error:"), "{out}");
    assert!(choice.is_none());
}

/// UT-PAP-198 (traces to DET-PAP-156), map leg: a fragment carrying a
/// reference's handle commits with the reference's exact bytes; an absent
/// or stale reference refuses by name rather than resurrecting a copy.
#[test]
fn ut_pap_198_widened_map_round_trips_a_transfer() {
    let uri = png_data_uri();
    let handle = crate::doc_images::handle_of(&uri);
    let reference_body =
        format!("<figure class=\"pap-figure\"><img src=\"{uri}\" alt=\"chart\"></figure>");
    let working = tools::annotate("<h1>Here</h1><p>anchor</p>");
    let p_id = tools::outline(&working)
        .into_iter()
        .find(|item| item.tag == "p")
        .unwrap()
        .id;
    let fragment = format!(
        "<figure class=\"pap-figure\"><img src=\"papyrus-image:{handle};image/png;64x48\" alt=\"chart\"></figure>"
    );

    // With the reference's live body in the map, the bytes cross whole.
    let out = dispatch_with_images(
        &call("insert_after", json!({ "id": p_id, "html": fragment })),
        &working,
        "",
        std::slice::from_ref(&reference_body),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    let committed = out.new_body.expect("the transfer applies");
    assert!(committed.contains(&uri), "the reference's exact bytes");
    assert!(committed.contains("pap-figure"), "classes intact");

    // Without the reference, the same fragment refuses naming the handle.
    let out = dispatch_with_images(
        &call("insert_after", json!({ "id": p_id, "html": fragment })),
        &working,
        "",
        &[],
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    assert!(out.new_body.is_none());
    assert!(out.result_text.contains(&handle), "{}", out.result_text);

    // Stale digest: the referenced image changed since the read, so the
    // old handle names nothing — refusal, never yesterday's bytes.
    let changed = reference_body.replace("base64,", "base64,AAAA");
    let out = dispatch_with_images(
        &call("insert_after", json!({ "id": p_id, "html": fragment })),
        &working,
        "",
        &[changed],
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    );
    assert!(out.new_body.is_none());
    assert!(out.result_text.contains(&handle), "{}", out.result_text);
}

// TEST-EVIDENCE: UT-PAP-203
// UT-PAP-203 (traces to DET-PAP-020): the request-size bound elides whole
// old exchanges — pairing integrity on every output, protected messages
// verbatim, one honest note per elided span.

fn exchange(id: &str, result_len: usize) -> Vec<ToolMessage> {
    vec![
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: id.into(),
            name: "read_element".into(),
            arguments: json!({ "id": id }),
            meta: None,
        }]),
        ToolMessage::ToolResult {
            call_id: id.into(),
            name: "read_element".into(),
            content: "x".repeat(result_len),
        },
    ]
}

/// Every `ToolResult`/`FileResult` must follow a call message that carries
/// its id, and every call must keep all of its results — the replay
/// contract every provider shares.
fn assert_pairing_integrity(messages: &[ToolMessage]) {
    let mut open_ids: Vec<String> = Vec::new();
    for message in messages {
        match message {
            ToolMessage::AssistantToolCalls(calls) => {
                open_ids = calls.iter().map(|call| call.id.clone()).collect();
            }
            ToolMessage::ToolResult { call_id, .. } | ToolMessage::FileResult { call_id, .. } => {
                assert!(open_ids.contains(call_id), "orphaned tool result {call_id}");
            }
            _ => open_ids.clear(),
        }
    }
}

fn conversation(exchanges: usize, result_len: usize) -> Vec<ToolMessage> {
    let mut messages = vec![
        ToolMessage::System("system prompt".into()),
        ToolMessage::User("user instruction".into()),
    ];
    for index in 0..exchanges {
        messages.extend(exchange(&format!("call-{index}"), result_len));
    }
    messages
}

#[test]
fn elision_bounds_the_request_oldest_first() {
    // Four exchanges of ~10k each; a 25k budget forces the two oldest out.
    let mut messages = conversation(4, 10_000);
    elide_oldest_exchanges(&mut messages, 25_000);
    let total: usize = messages.iter().map(message_chars).sum();
    assert!(total <= 25_000, "still {total} chars");
    assert_pairing_integrity(&messages);
    // Oldest went first: call-0 and call-1 gone, call-2 and call-3 intact.
    let remaining: Vec<String> = messages
        .iter()
        .filter_map(|message| match message {
            ToolMessage::AssistantToolCalls(calls) => Some(calls[0].id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(remaining, vec!["call-2".to_string(), "call-3".to_string()]);
    let notes = messages
        .iter()
        .filter(|message| matches!(message, ToolMessage::Assistant(text) if text == ELISION_NOTE))
        .count();
    assert_eq!(notes, 2, "one honest note per elided exchange");
}

#[test]
fn elision_never_touches_protected_messages() {
    // A budget far below even one exchange: everything elidable goes,
    // yet System, User, and the newest exchange survive verbatim.
    let mut messages = conversation(3, 10_000);
    elide_oldest_exchanges(&mut messages, 1_000);
    assert_pairing_integrity(&messages);
    assert!(matches!(&messages[0], ToolMessage::System(text) if text == "system prompt"));
    assert!(matches!(&messages[1], ToolMessage::User(text) if text == "user instruction"));
    let last_call = messages
        .iter()
        .rev()
        .find_map(|message| match message {
            ToolMessage::AssistantToolCalls(calls) => Some(calls[0].id.clone()),
            _ => None,
        })
        .expect("the newest exchange survives");
    assert_eq!(last_call, "call-2");
    assert!(
        matches!(&messages[messages.len() - 1], ToolMessage::ToolResult { content, .. } if content.len() == 10_000),
        "the newest exchange's result is verbatim"
    );
}

#[test]
fn elision_disabled_or_idle_changes_nothing() {
    let original = conversation(3, 10_000);

    let mut disabled = original.clone();
    elide_oldest_exchanges(&mut disabled, 0);
    assert_eq!(disabled, original, "zero disables the bound");

    let mut idle = original.clone();
    elide_oldest_exchanges(&mut idle, 1_000_000);
    assert_eq!(idle, original, "an under-budget conversation is untouched");
}

#[test]
fn an_irreducible_request_proceeds_intact() {
    // One oversized exchange: the newest is protected, so nothing can be
    // elided — the bound removes history, never the present.
    let mut messages = conversation(1, 50_000);
    let original = messages.clone();
    elide_oldest_exchanges(&mut messages, 1_000);
    assert_eq!(messages, original);
}

/// UT-PAP-203, loop wiring: the bound acts on what the loop actually
/// resends, not merely on a hand-built vector. A scripted model re-reads a
/// large element until the conversation exceeds the configured bound; the
/// last request the client receives must be bounded, marked, and intact.
#[tokio::test]
async fn ut_pap_646_hosted_loop_preserves_complete_exchanges() {
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    // One element of ~3k chars: each read exchange costs ~3k, so with a
    // 5k bound the second read forces the first exchange out.
    let body = format!("<p>{}</p>", "x".repeat(3_000));
    let read = |id: &str| ToolCall {
        id: id.into(),
        name: "read_element".into(),
        arguments: json!({ "id": "p1" }),
        meta: None,
    };
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Calls(vec![read("second")]),
        ToolChatResponse::Calls(vec![read("third")]),
        ToolChatResponse::Message("Done.".into()),
    ]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("survey".into())],
        &specs,
        body,
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![read("first")])),
        &tx,
        ToolLoopConfig {
            // Identical reads are the scripted vehicle here, not the
            // behavior under test: disable the pattern guards.
            max_identical_calls: 0,
            max_stale_reads: 0,
            max_request_chars: 5_000,
            ..test_loop_config()
        },
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("loop");
    assert_eq!(result.reply, "Done.");

    let requests = client.requests();
    let last = requests.last().expect("the loop made requests");
    let total: usize = last.iter().map(message_chars).sum();
    assert!(total > 5_000, "complete request retained: {total}");
    assert!(
        !last
            .iter()
            .any(|m| matches!(m, ToolMessage::Assistant(text) if text == ELISION_NOTE)),
        "the elision is marked in the request the model sees"
    );
    assert!(
        matches!(&last[0], ToolMessage::User(text) if text == "survey"),
        "the user's instruction survives"
    );
    assert_pairing_integrity(last);
    // The newest exchange rides in full: its 3k result is present.
    assert!(
        last.iter().any(|m| matches!(
            m,
            ToolMessage::ToolResult { content, .. } if content.len() >= 3_000
        )),
        "the newest read result is verbatim"
    );
}

#[tokio::test]
async fn ut_pap_334_helper_inspect_viewport_is_answered_and_cleaned_up() {
    // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
    // COUNTEREXAMPLE: helper inspection events are discarded, or timeout
    // leaves a pending request that a later turn can resolve.
    use crate::canvas_inspect::{
        CanvasInspectStore, FontFacts, InspectReport, MeasuredElement, Rect,
    };
    let store = CanvasInspectStore::new();
    let specs = model_tools::inspection_tool_specs();
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("Seen.".into())]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let inspect = InspectContext {
        store: &store,
        screenshot: None,
        document_id: "doc",
        turn_id: "helper-job",
        auto_verify_scripts: false,
    };
    let plugins = PluginAuthoringSnapshot::default();
    let loop_run = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("look".into())],
        &specs,
        "<p>body</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "inspect_viewport",
            json!({}),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(inspect),
        None,
        None,
        false,
        None,
    );
    let resolver = async {
        while let Some(ev) = rx.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let request_id = ev["request_id"].as_str().unwrap();
                store
                    .resolve(
                        "doc",
                        request_id,
                        Ok(InspectReport {
                            viewport: Rect {
                                x: 0.0,
                                y: 0.0,
                                width: 800.0,
                                height: 600.0,
                            },
                            document_height: 1200.0,
                            elements: vec![MeasuredElement {
                                index: 0,
                                id: String::new(),
                                tag: "p".into(),
                                rect: Rect {
                                    x: 0.0,
                                    y: 0.0,
                                    width: 700.0,
                                    height: 18.0,
                                },
                                clipped: false,
                                overlap_indexes: vec![],
                                overlaps: vec![],
                                font: FontFacts {
                                    size: "16px".into(),
                                    weight: "400".into(),
                                    color: "rgb(0, 0, 0)".into(),
                                },
                            }],
                            truncated: false,
                            total: 1,
                            clamped: false,
                            moved: false,
                            script_diagnostics: vec![],
                            script_diagnostics_total: 0,
                            script_diagnostics_truncated: false,
                        }),
                    )
                    .unwrap();
                break;
            }
        }
    };
    let (result, _) = tokio::join!(loop_run, resolver);
    let result = result.expect("helper inspect loop");
    assert!(result.reply.contains("Seen."));
    let inspect_result = client.requests()[0]
        .iter()
        .find_map(|message| match message {
            ToolMessage::ToolResult { name, content, .. } if name == "inspect_viewport" => {
                Some(content.clone())
            }
            _ => None,
        });
    let content = inspect_result.expect("inspection result reached the helper");
    assert!(
        content.contains("viewport") && !content.starts_with("error:"),
        "helper received measured geometry: {content}"
    );
    store.finish_turn("helper-job");
    assert_eq!(store.pending_count(), 0);
}

// Local models are not part of the first Windows release (REQ-PAP-255,
// issue #1172); there every local entry reports the Windows reason.
#[cfg(not(windows))]
#[tokio::test]
async fn ut_pap_619_prism_local_image_handoffs_keep_source_authority() {
    for provider in [
        "prism",
        "mistralrs",
        "ollama",
        "ollama-cloud",
        "xai",
        "openai",
        "anthropic",
        "gemini",
        "moonshot",
        "deepseek",
        "unknown",
    ] {
        assert_eq!(
            crate::config::local_file_handoff(provider),
            provider == "prism" || crate::config::in_process(provider)
        );
    }
    // CONFORMANCE: REQ-PAP-343 / UT-PAP-619
    // COUNTEREXAMPLE: Prism waits for external transmission consent, records a
    // hosted handoff, or delivers image bytes from an unauthorized source.
    for tool in ["upload_file", "view_image", "denied-source"] {
        let temp = tempfile::tempdir().unwrap();
        let bytes = noisy_png();
        let document_id = "prism-local-image";
        let (sources, source_id, document_dir) =
            upload_fixture(&temp, document_id, "diagram.png", &bytes);
        let capability = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        let uri = png_data_uri();
        let body = format!("<p><img src=\"{uri}\" alt=\"diagram\"></p>");
        let invocation = match tool {
            "view_image" => call(
                "view_image",
                json!({"handle": crate::doc_images::handle_of(&uri)}),
            ),
            "denied-source" => call(
                "upload_file",
                json!({"source_id": "not-authorized", "path": "diagram.png"}),
            ),
            _ => call(
                "upload_file",
                json!({"source_id": source_id, "path": "diagram.png"}),
            ),
        };
        let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("done".into())]);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let limits = SearchLimits::shipped();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            run_tool_loop_with_sources(
                &client,
                vec![ToolMessage::User("inspect".into())],
                &[],
                body.clone(),
                ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![invocation])),
                &tx,
                test_loop_config(),
                false,
                &[],
                &[],
                &PluginAuthoringSnapshot::default(),
                Some((&sources, document_id, &limits)),
                true,
                Some(UploadContext {
                    sources: &sources,
                    document_id,
                    turn_id: "prism-turn",
                    capability: &capability,
                    model_id: "bonsai",
                    model_label: "Bonsai 2 27B",
                    destination: "prism/prism-ml/Ternary-Bonsai-2-27B-gguf",
                    provider: "prism",
                    auto_approve_uploads: false,
                }),
                None,
                None,
                None,
                true,
                None,
            ),
        )
        .await
        .expect("a local image handoff must not wait for external consent")
        .unwrap();
        assert_eq!(result.reply, "done");
        assert_eq!(
            result.body, body,
            "image handoffs must not mutate the document"
        );
        let requests = client.requests();
        let delivered: Vec<_> = requests
            .iter()
            .flatten()
            .filter_map(|m| match m {
                ToolMessage::FileResult { file, .. } => Some(file),
                _ => None,
            })
            .collect();
        assert_eq!(
            delivered.len(),
            usize::from(tool != "denied-source"),
            "{tool}"
        );
        if let Some(file) = delivered.first() {
            assert_eq!(file.bytes.as_slice(), bytes.as_slice());
            assert_eq!(file.mime_type, "image/png");
            assert!(!file.name.is_empty());
        }
        drop(tx);
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(!events
            .iter()
            .any(|event| event["type"] == "file_upload_consent_required"));
        assert!(!document_dir.join("model-upload-consents.json").exists());
        if tool == "denied-source" {
            assert!(requests.iter().flatten().any(|m| matches!(m, ToolMessage::ToolResult { content, .. } if content.starts_with("error:"))));
            continue;
        }
        let records = sources.uploads().disclosures(document_id).unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert!(!record.id.is_empty());
        assert!(!record.timestamp.is_empty());
        assert_eq!(record.provider, "prism");
        assert_eq!(record.model_id, "bonsai");
        assert_eq!(record.model_label, "Bonsai 2 27B");
        assert!(record.local);
        assert_eq!(record.scope, "local");
        assert_eq!(record.status, "success");
        assert_eq!(record.detail, None);
        assert_eq!(record.mime_type, "image/png");
        assert_eq!(record.size, bytes.len() as u64);
        if tool == "upload_file" {
            assert_eq!(record.name, "diagram.png");
            assert!(record.path.ends_with("/diagram.png"));
        } else {
            assert_eq!(
                record.name,
                format!(
                    "document image {}{}",
                    crate::doc_images::PLACEHOLDER_SCHEME,
                    crate::doc_images::handle_of(&uri)
                )
            );
            assert_eq!(record.path, "embedded in this document");
        }
        let persisted: serde_json::Value = serde_json::from_str(
            &crate::library_fs::read_to_string(document_dir.join("model-upload-access.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(persisted[0], serde_json::to_value(record).unwrap());
    }
}

#[test]
fn ut_pap_062_file_size_cannot_trigger_exchange_elision() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: a large approved file causes its completed exchange to be silently dropped.
    let file = crate::llm::attachment_tests::file("application/pdf", 635187);
    let call = |id: &str| {
        ToolMessage::AssistantToolCalls(vec![ToolCall {
            id: id.into(),
            name: "upload_file".into(),
            arguments: serde_json::json!({}),
            meta: None,
        }])
    };
    let mut messages = vec![
        call("file-call"),
        file,
        call("next"),
        ToolMessage::ToolResult {
            call_id: "next".into(),
            name: "get_outline".into(),
            content: "small".into(),
        },
    ];
    elide_oldest_exchanges(&mut messages, 1000);
    assert_eq!(messages.len(), 4);
    let ToolMessage::FileResult { file, .. } = &messages[1] else {
        panic!("original file exchange was elided")
    };
    assert_eq!(file.bytes.len(), 635187);
}

// Deterministic guard assertions only. Real provider proof is ST-PAP-044/294.
#[tokio::test]
async fn ut_pap_639_tool_text_is_not_an_executed_call() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-639
    // COUNTEREXAMPLE: textual XML edits the document, is accepted as success,
    // retries indefinitely, or a quoted example triggers an actual operation.
    let specs = tool_specs();
    for spec in &specs {
        for text in [
            format!("<{} arg=\"value\">", spec.name),
            format!(" \n<{} /> ", spec.name),
            format!("<{}></{}>", spec.name, spec.name),
        ] {
            assert!(turn::standalone_tool_text(&text, &specs), "{text}");
        }
    }
    for text in [
        "Done",
        "<unknown_tool />",
        "<replace_document_extra />",
        "`<replace_document />`",
        "```xml\n<replace_document />\n```",
        "Example: <replace_document />",
        "<replace_document /> is an example.",
        "<replace_document /> is an example of <code>",
        "<replace_document></replace_document> explains <code>",
        "<replace_document",
    ] {
        assert!(!turn::standalone_tool_text(text, &specs), "{text}");
    }
    let malformed = r#"<replace_document html="<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>UTC Date</title></head><body><p>Tuesday, September 29, 2026</p></body></html>">"#;
    assert!(turn::standalone_tool_text(malformed, &specs));
    for variant in ["native", "repeated", "explanation"] {
        let responses = match variant {
            "native" => vec![
                ToolChatResponse::Calls(vec![call(
                    "replace_document",
                    json!({"html":"<p>Actual native edit</p>"}),
                )]),
                ToolChatResponse::Message("Done".into()),
            ],
            "repeated" => vec![ToolChatResponse::Message(malformed.into())],
            _ => vec![ToolChatResponse::Message(
                "This was only an example; no edit was requested.".into(),
            )],
        };
        let client = ScriptedClient::with_tools(responses);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = run_tool_loop(
            &client,
            vec![ToolMessage::User("Original request authority".into())],
            &specs,
            "<p>Original</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Message(malformed.into())),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::default(),
        )
        .await;
        let requests = client.requests();
        assert_eq!(requests.len(), if variant == "native" { 2 } else { 1 });
        assert!(
            matches!(&requests[0][0], ToolMessage::User(text) if text == "Original request authority")
        );
        let feedback = requests[0]
            .iter()
            .filter_map(|m| match m {
                ToolMessage::User(t) if t.contains("That text was not executed") => Some(t),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(feedback.len(), 1);
        assert!(feedback[0].contains("if it authorizes an operation"));
        assert!(feedback[0].contains("example or no operation"));
        assert!(requests[0].iter().all(|m| !matches!(
            m,
            ToolMessage::AssistantToolCalls(_) | ToolMessage::ToolResult { .. }
        )));
        drop(tx);
        let mut tools = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if event["type"] == "tool" {
                tools.push(event["name"].as_str().unwrap().to_string());
            }
        }
        if variant == "repeated" {
            let result = result.unwrap();
            assert!(result
                .failed
                .as_deref()
                .unwrap()
                .contains("after one correction"));
            assert_eq!(result.body, "<p>Original</p>");
            assert!(!result.write_attempted && !result.interrupted);
            assert_eq!(result.failed_cause.as_deref(), Some("model"));
            assert!(tools.is_empty());
        } else {
            let result = result.unwrap();
            if variant == "native" {
                assert!(
                    result.body.starts_with("<p ")
                        && result.body.ends_with(">Actual native edit</p>"),
                    "{}",
                    result.body
                );
                assert_eq!(result.body.matches("<p ").count(), 1);
                assert!(!result.body.contains("Original"));
            } else {
                assert_eq!(result.body, "<p>Original</p>");
            }
            assert_eq!(result.write_attempted, variant == "native");
            assert_eq!(
                tools,
                if variant == "native" {
                    vec!["replace_document"]
                } else {
                    vec![]
                }
            );
        }
    }
}

#[tokio::test]
async fn ut_pap_639_protocol_failure_preserves_prior_native_edit() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-639
    // COUNTEREXAMPLE: a repeated textual invocation discards the earlier native
    // edit and provider usage when the loop returns a bare error.
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message("<replace_document html=\"ignored\">".into()),
        ToolChatResponse::Message("<replace_document html=\"also ignored\">".into()),
    ]);
    let mut first = ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
        "replace_document",
        json!({"html":"<p>Keep this native edit</p>"}),
    )]));
    first.usage = Some(TokenUsage {
        input: Some(10),
        output: Some(5),
        total: Some(15),
        ..Default::default()
    });
    first.call_id = "measured-native-edit".into();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("Make an edit".into())],
        &tool_specs(),
        "<p>Original</p>".into(),
        first,
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .await
    .unwrap();
    assert!(result.body.ends_with(">Keep this native edit</p>"));
    assert!(!result.body.contains("ignored") && !result.body.contains("Original"));
    assert!(result.write_attempted && result.interrupted && !result.watchdog_stopped);
    assert!(
        result.failed.is_none() && result.failed_cause.is_none(),
        "the HTTP route must reach the interrupted commit path"
    );
    assert!(result.design.is_none());
    assert!(result
        .usage_calls
        .iter()
        .any(|(id, usage)| id == "measured-native-edit"
            && usage.as_ref().is_some_and(|u| u.total == Some(15))));
    assert_eq!(client.requests().len(), 2);
    drop(tx);
    let mut edits = 0;
    let mut interruption = None;
    while let Ok(event) = rx.try_recv() {
        if event["type"] == "loop_interrupted" {
            interruption = Some(event.clone());
        }
        if event["type"] == "tool" && event["name"] == "replace_document" {
            edits += 1;
        }
    }
    assert_eq!(edits, 1);
    let interruption = interruption.unwrap();
    assert_eq!(interruption["changed"], true);
    assert!(interruption["fact"]
        .as_str()
        .unwrap()
        .contains("after one correction"));
}

#[tokio::test]
async fn ut_pap_639_unknown_id_gets_one_native_repair_opportunity() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-639
    // COUNTEREXAMPLE: the model's invented id and subsequent printed call end
    // the turn without a native repair opportunity, or text executes as a tool.
    for mode in ["repair", "explain", "successful_batch"] {
        let printed = ToolChatResponse::Message(r#"I'll read the outline. {"name":"append_child","parameters":{"id":"invented","html":"<p>Never execute</p>"}}"#.into());
        let native = ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({"html":"<p>Native repaired</p>"}),
        )]);
        let responses = match mode {
            "repair" => vec![printed, native, ToolChatResponse::Message("Done".into())],
            "explain" => vec![
                printed,
                ToolChatResponse::Message("I cannot identify the target.".into()),
            ],
            _ => vec![native, ToolChatResponse::Message("Done".into())],
        };
        let client = ScriptedClient::with_tools(responses);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let result = run_tool_loop(
            &client,
            vec![ToolMessage::User("Original authorized edit".into())],
            &tool_specs(),
            "<p>Original</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "append_child",
                json!({"id":"get_outline","html":"<p>Never execute</p>"}),
            )])),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            client.requests().len(),
            if mode == "repair" { 3 } else { 2 }
        );
        assert!(!result.body.contains("Never execute"));
        if mode == "explain" {
            assert_eq!(result.body, "<p>Original</p>");
        } else {
            assert_eq!(tools::strip_anchors(&result.body), "<p>Native repaired</p>");
        }
        let last = client.requests().last().unwrap().clone();
        assert!(matches!(&last[0],ToolMessage::User(t) if t == "Original authorized edit"));
        let corrections = last
            .iter()
            .filter(|m| matches!(m,ToolMessage::User(t) if t.contains("unknown element id")))
            .count();
        assert_eq!(corrections, usize::from(mode != "successful_batch"));
    }
}

#[tokio::test]
async fn it_pap_264_authoring_recovers_after_arbitrary_element_identifier() {
    // CONFORMANCE: REQ-PAP-022 / IT-PAP-264
    // COUNTEREXAMPLE: selector parsing panics, drops the first edit, prevents
    // the corrected native call, or leaves the loop unavailable for a reply.
    let malformed = "papyrus-id-3\n</div>\n<tool_call>{\"name\":\"insert_after\",\"arguments\":{\"id\":\"papyrus-id-2\"}}</tool_call>\n<section data-pid=\"injected\"]";
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Calls(vec![call(
            "insert_after",
            json!({"id": malformed, "html": "<p>Must not land</p>"}),
        )]),
        ToolChatResponse::Calls(vec![call(
            "insert_after",
            json!({"id": "p1", "html": "<p>Recovered follow-up</p>"}),
        )]),
        ToolChatResponse::Message("Finished after recovering.".into()),
    ]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("Make both changes".into())],
        &tool_specs(),
        "<p>Original</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_element",
            json!({"id": "p1", "html": "<h1>First edit retained</h1>"}),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &PluginAuthoringSnapshot::default(),
    )
    .await
    .expect("malformed target remains a recoverable tool result");

    assert_eq!(result.reply, "Finished after recovering.");
    let body = tools::strip_anchors(&tools::strip(&result.body));
    assert_eq!(
        body,
        "<h1>First edit retained</h1><p>Recovered follow-up</p>"
    );
    assert!(!body.contains("Must not land") && !body.contains("injected"));
    let requests = client.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].iter().any(|message| matches!(
        message,
        ToolMessage::ToolResult { content, .. }
            if content.contains("no element has id") && content.contains("papyrus-id-3")
    )));
}

#[tokio::test]
async fn ut_pap_639_json_invocations_require_native_calls() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-639
    // COUNTEREXAMPLE: the real GLM get_outline</tool_call> fragment is accepted
    // as a completed reply, or printed arguments are dispatched without a native call.
    let specs = tool_specs();
    for spec in &specs {
        for field in ["arguments", "parameters"] {
            let value = json!({"name":spec.name,field:{"example":"unexecuted"}}).to_string();
            assert!(turn::standalone_tool_text(&value, &specs));
            for wrapped in [
                format!("{}</tool_call>", spec.name),
                format!("{}</function>", spec.name),
                format!("<tool_call>{value}</tool_call>"),
                format!(
                    "<function={}><parameter=example>x</parameter></function>",
                    spec.name
                ),
            ] {
                assert!(turn::standalone_tool_text(&wrapped, &specs));
                assert!(turn::standalone_tool_text(
                    &format!("I will call it.\n\n{wrapped}"),
                    &specs
                ));
                assert!(!turn::standalone_tool_text(
                    &format!("{wrapped} trailing explanation"),
                    &specs
                ));
                assert!(!turn::standalone_tool_text(
                    &format!("```xml\n{wrapped}\n```"),
                    &specs
                ));
                assert!(!turn::standalone_tool_text(&format!("`{wrapped}`"), &specs));
            }
            assert!(turn::standalone_tool_text(
                &format!("I will call the tool.\n\n{value}"),
                &specs
            ));
        }
    }
    let captured = r#"Since the document is empty, I will use the "replace_document" tool to replace it with the new content.

{"name": "replace_document", "parameters": {"html": "<h1>Real model verification</h1><p>M15-FIRST</p>"}}"#;
    assert!(turn::standalone_tool_text(captured, &specs));
    for value in [
        r#"{"name":"unknown_tool","arguments":{}}"#,
        r#"<tool_call>{"name":"unknown_tool","arguments":{}}</tool_call>"#,
        "<function=unknown_tool><parameter=html>x</parameter></function>",
        "<function=replace_document_extra><parameter=html>x</parameter></function>",
        "<function=replace_document>x</function></function>",
        "<function=replace_document>unclosed",
        "unknown_tool</tool_call>",
        "get_outline</tool_call></tool_call>",
        "get_outline</function></function>",
        "Inline prose get_outline</tool_call>",
        "\"get_outline</tool_call>\"",
        r#"<tool_call>{"name":"replace_document","arguments":{}}</tool_call> trailing"#,
        r#"{"name":"replace_document","arguments":"string"}"#,
        r#"{"name":"replace_document","arguments":{},"example":true}"#,
        r#"{"name":"replace_document"}"#,
        r#"`{"name":"replace_document","arguments":{}}`"#,
        "```json\n{\"name\":\"replace_document\",\"arguments\":{}}\n```",
        "~~~json\n{\"name\":\"replace_document\",\"arguments\":{}}\n~~~",
        r#"Here is inline data: {"name":"replace_document","arguments":{}}"#,
    ] {
        assert!(!turn::standalone_tool_text(value, &specs), "{value}");
    }
    for captured in [
        captured,
        "get_outline</tool_call>",
        "get_outline</function>",
        r#"<tool_call>{"name":"replace_document","arguments":{"html":"M15-FIRST"}}</tool_call>"#,
        "<function=replace_document><parameter=html>M15-FIRST</parameter></function>",
    ] {
        for repeat in [false, true] {
            let next = if repeat {
                vec![ToolChatResponse::Message(captured.into())]
            } else {
                vec![
                    ToolChatResponse::Calls(vec![call(
                        "replace_document",
                        json!({"html":"<p>Actual native edit</p>"}),
                    )]),
                    ToolChatResponse::Message("Done".into()),
                ]
            };
            let client = ScriptedClient::with_tools(next);
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let result = run_tool_loop(
                &client,
                vec![ToolMessage::User("Original authority".into())],
                &specs,
                "<p>Original</p>".into(),
                ToolChatStep::unmeasured(ToolChatResponse::Message(captured.into())),
                &tx,
                test_loop_config(),
                false,
                &[],
                &[],
                &PluginAuthoringSnapshot::default(),
            )
            .await
            .unwrap();
            assert_eq!(client.requests().len(), if repeat { 1 } else { 2 });
            assert!(!result.body.contains("M15-FIRST"));
            assert_eq!(
                tools::strip_anchors(&result.body),
                if repeat {
                    "<p>Original</p>"
                } else {
                    "<p>Actual native edit</p>"
                }
            );
            assert_eq!(result.failed.is_some(), repeat);
            assert_eq!(result.write_attempted, !repeat);
            assert!(!result.watchdog_stopped);
            assert!(!result.interrupted);
            assert!(result.design.is_none());
            assert_eq!(result.failed_cause.as_deref(), repeat.then_some("model"));
            assert_eq!(
                result.changes.targets,
                if repeat { vec![] } else { vec![0] }
            );
            assert_eq!(result.changes.fallback, None);
            let calls = if repeat { 2 } else { 3 };
            let mut expected_usage = TurnUsage::default();
            for _ in 0..calls {
                expected_usage.record(None);
            }
            assert_eq!(result.usage, expected_usage);
            assert_eq!(result.usage_calls.len(), calls);
            assert!(result
                .usage_calls
                .iter()
                .all(|(id, usage)| !id.is_empty() && usage.is_none()));
            if repeat {
                assert_eq!(result.failed.as_deref(), Some(result.reply.as_str()));
                assert!(result
                    .reply
                    .contains("after one correction; the text was not executed"));
            } else {
                assert_eq!(result.reply, "Done");
            }
            assert!(
                matches!(&client.requests()[0][0],ToolMessage::User(t) if t=="Original authority")
            );
            assert!(matches!(&client.requests()[0][1], ToolMessage::Assistant(t) if t == captured));
            assert!(
                matches!(&client.requests()[0][2], ToolMessage::User(t) if t.contains("native tool-call channel") && t.contains("original user request"))
            );
        }
    }
}

#[tokio::test]
async fn ut_pap_639_synthesized_discovery_text_requires_native_channel() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-639
    // COUNTEREXAMPLE: advertised find_tools is missing from original specs,
    // so its printed invocation is accepted without the bounded correction.
    struct Local(ScriptedClient);
    #[async_trait::async_trait]
    impl LlmClient for Local {
        fn name(&self) -> String {
            "llamacpp/qwen".into()
        }
        async fn chat_stream(&self, _: ChatRequest) -> Result<TokenStream, LlmError> {
            unreachable!()
        }
        async fn chat_tools(
            &self,
            messages: Vec<ToolMessage>,
            specs: &[ToolSpec],
        ) -> Result<ToolChatStep, LlmError> {
            self.0.chat_tools(messages, specs).await
        }
    }
    for text in [
        r#"<find_tools query="insert_after" />"#,
        r#"{"name":"find_tools","arguments":{"query":"insert_after"}}"#,
    ] {
        // Issue #1687: find_tools is advertised only when an integration
        // tool exists, so the catalogue carries one.
        let mut specs = tool_specs();
        specs.push(ToolSpec {
            name: "mcp__linear__list_teams".into(),
            description: "List teams".into(),
            parameters: json!({"type": "object", "properties": {}}),
        });
        assert!(!specs.iter().any(|s| s.name == "find_tools"));
        let client = Local(ScriptedClient::with_tools(vec![ToolChatResponse::Message(
            text.into(),
        )]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = run_tool_loop(
            &client,
            vec![ToolMessage::User("Original request".into())],
            &specs,
            "<p>Original</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Message(text.into())),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &PluginAuthoringSnapshot::default(),
        )
        .await
        .unwrap();
        assert_eq!(client.0.requests().len(), 1);
        assert!(client.0.offered_tools()[0]
            .iter()
            .any(|name| name == "find_tools"));
        assert!(result
            .failed
            .as_deref()
            .is_some_and(|error| error.contains("after one correction")));
        assert_eq!(result.body, "<p>Original</p>");
        assert!(!result.write_attempted);
        drop(tx);
        while let Ok(event) = rx.try_recv() {
            assert_ne!(event["type"], "tool");
        }
    }
}

#[test]
fn ut_pap_014_native_authoring_contract_uses_actual_targets_and_clean_fragments() {
    // CONFORMANCE: REQ-PAP-020 / UT-PAP-014
    // COUNTEREXAMPLE: a sequential p7 example invites invented targets, or native
    // transport wrappers are emitted as authored HTML, or a requested paragraph
    // is supplied as entity-encoded literal tag text without corrective guidance.
    let prompt = tool_system_prompt();
    for clause in [
        "native tool-call channel",
        "copy the exact id",
        "fresh opaque ids",
        "last top-level element",
        "append_document",
        "insert_after",
        "actual container",
        "transport wrappers",
        "explicitly requests replacing the entire",
        "replace_document needs no element id",
    ] {
        assert!(prompt.contains(clause), "missing native contract: {clause}");
    }
    let authored_html_rule = "Use an authored HTML fragment only, without native tool transport wrappers, markdown, code fences or <html>/<head>/<body> wrappers. Write structural HTML with real tags, such as <p>Text</p>. Do not entity-encode a whole fragment as &lt;p&gt;Text&lt;/p&gt;: that displays literal tag text instead of a paragraph. Escape literal text and attribute values only when needed; preserve intentionally encoded HTML examples as literal content.";
    let whole = build_request(&doc("<p>Existing</p>"), "Add a paragraph", None).system;
    for assembled in [&prompt, &whole] {
        assert!(
            assembled.contains(authored_html_rule),
            "both prompt paths require the complete structural-versus-literal rule"
        );
    }
    let specs = tool_specs();
    let mut id_fields = 0;
    let mut html_fields = 0;
    for spec in specs {
        if let Some(properties) = spec.parameters["properties"].as_object() {
            for (name, schema) in properties {
                let description = schema["description"].as_str().unwrap_or("");
                if name == "id"
                    && [
                        "read_element",
                        "replace_element",
                        "delete_element",
                        "edit_script",
                        "insert_before",
                        "insert_after",
                        "append_child",
                    ]
                    .contains(&spec.name.as_str())
                {
                    id_fields += 1;
                    assert!(description.contains("copy the exact id"));
                    assert!(!description.contains("p7"));
                }
                if name == "html" {
                    html_fields += 1;
                    assert!(description.contains("authored HTML fragment"));
                    assert!(description.contains("real tags"));
                    assert!(description.contains("transport wrappers"));
                    assert!(
                        description.len() < authored_html_rule.len(),
                        "{} should carry compact reminder rather than repeating whole rule",
                        spec.name
                    );
                }
            }
        }
    }
    assert_eq!(id_fields, 7);
    assert_eq!(html_fields, 6);
}

#[test]
fn ut_pap_019_native_document_append_preserves_root_order_and_authority() {
    // CONFORMANCE: REQ-PAP-020 / UT-PAP-019
    // COUNTEREXAMPLE: NEXT is nested in the heading before FIRST, existing bytes
    // or identities change, an invalid append mutates, or helpers gain a writer.
    let schema = tool_specs()
        .into_iter()
        .find(|s| s.name == "append_document")
        .expect("native document append tool");
    assert_eq!(schema.parameters["required"], json!(["html"]));
    assert_eq!(schema.parameters["additionalProperties"], false);
    assert_eq!(
        schema.parameters["properties"].as_object().unwrap().len(),
        1
    );
    assert_eq!(schema.parameters["properties"]["html"]["type"], "string");
    assert!(is_write_tool("append_document"));
    assert!(live_document_mutation_effect("append_document"));
    assert!(!helper_tool_specs()
        .iter()
        .any(|s| s.name == "append_document"));
    let plugins = PluginAuthoringSnapshot::default();
    for original in ["", "<h1>Title</h1><p>FIRST</p>"] {
        let annotated = tools::annotate(&tools::anchor(original));
        let old = tools::outline(&annotated);
        let out = dispatch(
            &call(
                "append_document",
                json!({"html":"<p>NEXT</p><p>RESUME</p>"}),
            ),
            &annotated,
            true,
            &[],
            &[],
            &plugins,
        );
        assert_eq!(out.result_text, "ok: append_document applied");
        let body = out.new_body.unwrap();
        assert_eq!(
            tools::strip_anchors(&tools::strip(&body)),
            format!("{original}<p>NEXT</p><p>RESUME</p>")
        );
        assert!(body.starts_with(&annotated));
        let outline = tools::outline(&body);
        for (before, after) in old.iter().zip(&outline) {
            assert_eq!(before.id, after.id);
            assert_eq!(before.tag, after.tag);
            assert_eq!(before.preview, after.preview);
            assert_eq!(before.depth, after.depth);
        }
        for added in &outline[old.len()..] {
            assert_eq!(added.depth, 0);
            assert_eq!(added.tag, "p");
            assert!(added.id.starts_with("p_"));
        }
        let next = dispatch(
            &call("append_document", json!({"html":"<p>LAST</p>"})),
            &body,
            true,
            &[],
            &[],
            &plugins,
        );
        assert_eq!(next.result_text, "ok: append_document applied");
        let next = next.new_body.unwrap();
        assert!(next.starts_with(&body));
        let ids: std::collections::HashSet<_> =
            tools::outline(&next).into_iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), old.len() + 3);
        for args in [
            json!({}),
            json!({"html":5}),
            json!({"html":"<tr><td>orphan</td></tr>"}),
            json!({"html":"<img src=\"papyrus-image:0123456789abcdef\">"}),
        ] {
            let bad = dispatch(
                &call("append_document", args),
                &body,
                true,
                &[],
                &[],
                &plugins,
            );
            assert!(bad.result_text.starts_with("error:"), "{}", bad.result_text);
            assert!(bad.new_body.is_none());
        }
    }
    // CONFORMANCE: REQ-PAP-022 / UT-PAP-019
    // COUNTEREXAMPLE: silently decoding an intentional literal HTML example
    // turns it into a paragraph, or encoding a real paragraph removes its root.
    for original in ["", "<h1>Unchanged</h1><p>Earlier &amp; exact</p>"] {
        for (fragment, structural) in [
            ("<p>Next &amp; exact</p>", true),
            ("<pre>&lt;p&gt;Next &amp; exact&lt;/p&gt;</pre>", false),
        ] {
            let annotated = tools::annotate(&tools::anchor(original));
            let before = tools::outline(&annotated);
            let outcome = dispatch(
                &call("append_document", json!({"html":fragment})),
                &annotated,
                true,
                &[],
                &[],
                &plugins,
            );
            assert_eq!(outcome.result_text, "ok: append_document applied");
            let body = outcome.new_body.expect("both valid forms apply unchanged");
            assert_eq!(
                tools::strip_anchors(&tools::strip(&body)),
                format!("{original}{fragment}")
            );
            assert!(body.starts_with(&annotated));
            let after = tools::outline(&body);
            assert_eq!(after.len(), before.len() + 1);
            for (old, retained) in before.iter().zip(&after) {
                assert_eq!(old.id, retained.id);
                assert_eq!(old.tag, retained.tag);
                assert_eq!(old.preview, retained.preview);
                assert_eq!(old.depth, retained.depth);
            }
            let added = after.last().unwrap();
            assert_eq!(added.tag, if structural { "p" } else { "pre" });
            assert_eq!(added.depth, 0);
            assert_eq!(
                added.preview,
                if structural {
                    "Next &amp; exact"
                } else {
                    "&lt;p&gt;Next &amp; exact&lt;/p&gt;"
                }
            );
            assert!(added.id.starts_with("p_"));
            assert!(before.iter().all(|old| old.id != added.id));
        }
    }
    // Strict mode is the existing configured policy, not a new universal veto.
    let loose = dispatch(
        &call("append_document", json!({"html":"<li>loose</li>"})),
        "",
        false,
        &[],
        &[],
        &plugins,
    );
    assert_eq!(loose.result_text, "ok: append_document applied");
    assert_eq!(
        tools::strip_anchors(&tools::strip(&loose.new_body.unwrap())),
        "<li>loose</li>"
    );
    let uri = png_data_uri();
    let original = format!("<img src=\"{uri}\" alt=\"original\">");
    let handle = crate::doc_images::handle_of(&uri);
    let out = dispatch(
        &call(
            "append_document",
            json!({"html":format!("<img src=\"papyrus-image:{handle}\" alt=\"copy\">")}),
        ),
        &tools::annotate(&original),
        true,
        &[],
        &[],
        &plugins,
    );
    let union = dispatch_with_images(
        &call(
            "append_document",
            json!({"html":format!("<img src=\"papyrus-image:{handle}\" alt=\"copy\">")}),
        ),
        "",
        &original,
        &[],
        true,
        &[],
        &[],
        &plugins,
    );
    assert_eq!(union.result_text, "ok: append_document applied");
    assert_eq!(
        tools::strip_anchors(&tools::strip(&union.new_body.unwrap())),
        format!("<img src=\"{uri}\" alt=\"copy\">")
    );
    assert_eq!(out.result_text, "ok: append_document applied");
    assert_eq!(
        tools::strip_anchors(&tools::strip(&out.new_body.unwrap())),
        format!("{original}<img src=\"{uri}\" alt=\"copy\">")
    );
}

#[test]
fn ut_pap_019_native_transport_markup_is_not_an_html_argument() {
    // CONFORMANCE: REQ-PAP-020 / UT-PAP-019
    // COUNTEREXAMPLE: Bonsai omits </parameter> and subsequent native calls
    // become authored HTML; raw-text examples are incorrectly filtered.
    let original = "<section><p>Keep</p></section>";
    let annotated = tools::annotate(&tools::anchor(original));
    let plugins = PluginAuthoringSnapshot::default();
    for name in [
        "replace_document",
        "append_document",
        "replace_element",
        "insert_before",
        "insert_after",
        "append_child",
    ] {
        for strict in [false, true] {
            for invalid in ["<h1>Title</h1><p>FIRST</p></function></tool_call><tool_call><function=get_outline></function></tool_call><tool_call><function=read_element><parameter=id>p1", "<tool_call>unexpected protocol</tool_call>", "<p>Title</p></tool_call>", "<TOOL_CALL><FUNCTION=x></FUNCTION></TOOL_CALL>", "<parameter=html><p>residue</p></parameter>"] {
                let out=dispatch(&call(name,json!({"id":"p1","html":invalid})),&annotated,strict,&[],&[],&plugins);
                assert!(out.new_body.is_none(),"{name}: native residue mutated content");
                assert!(out.result_text.starts_with("error:"));
                assert!(out.result_text.contains("</parameter>"));
            }
            for valid in [
                r#"<script>const example = '<tool_call><function=x><parameter=html>';</script>"#,
                r#"<style>/* <tool_call><function=x><parameter=html> */ p { color:red; }</style>"#,
                "<!-- <tool_call><function=x><parameter=html> --><p>Example</p>",
                "<p>&lt;tool_call&gt;&lt;function=x&gt;</p>",
                r#"<p title="<tool_call><function=x><parameter=html>">Example</p>"#,
                "<function>Authored custom element</function><parameter>Content</parameter>",
                "<textarea><tool_call><function=x></tool_call></textarea>",
                "<title><tool_call>Literal</tool_call></title>",
                "<xmp><tool_call>Literal</tool_call></xmp>",
                "<plaintext><tool_call>Literal</tool_call>",
            ] {
                let out = dispatch(
                    &call(name, json!({"id":"p1","html":valid})),
                    &annotated,
                    strict,
                    &[],
                    &[],
                    &plugins,
                );
                assert_eq!(out.result_text, format!("ok: {name} applied"));
                let body = tools::strip_anchors(&tools::strip(&out.new_body.unwrap()));
                assert!(
                    body.contains(valid),
                    "{name}: changed legitimate literal bytes"
                );
            }
        }
    }
}

#[test]
fn ut_pap_014_current_request_does_not_replay_completed_edits() {
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-014
    // CONFORMANCE: REQ-PAP-020 / UT-PAP-014
    // COUNTEREXAMPLE: Kimi appends NEXT then replays the old whole replacement,
    // while reporting the discarded intermediate edit as completed.
    for history in [
        crate::llm::HistoryAvailability::Included,
        crate::llm::HistoryAvailability::OnDemand,
    ] {
        let prompt = prompt::tool_system_prompt_with_history(history);
        for clause in [
            "The newest user request is the task for this turn",
            "Earlier requests and completed edits are history, not pending work",
            "Never replay a completed earlier edit",
            "For an append-only request, preserve the current document",
            "never restore an earlier whole-document snapshot",
            "verify the final current content with get_outline and read_element",
            "an intermediate successful edit may have been changed by a later call",
        ] {
            assert!(
                prompt.contains(clause),
                "missing current-request contract: {clause}"
            );
        }
        assert_eq!(
            prompt
                .matches("The newest user request is the task for this turn")
                .count(),
            1
        );
        assert!(prompt.contains(prompt::history_prompt(
            history == crate::llm::HistoryAvailability::Included
        )));
    }
}

#[test]
fn ut_pap_705_every_authoring_prompt_asks_for_linked_languages() {
    // CONFORMANCE: REQ-PAP-362 / UT-PAP-705
    // COUNTEREXAMPLE: one assembly path omits the rule, so multilingual
    // documents written through it never link their languages (#1085).
    let prompts = [
        (
            "whole",
            build_request(&doc("<p>Body</p>"), "write something", None).system,
        ),
        (
            "guide:parallel-languages",
            crate::authoring::guides::guide_for("parallel-languages", false).unwrap(),
        ),
        (
            "openai",
            crate::llm::openai::prompt::openai_tool_system_prompt(),
        ),
    ];
    for (name, prompt) in &prompts {
        assert_eq!(prompt.matches(PARALLEL_LANGUAGE_RULE).count(), 1, "{name}");
    }
    let tool = tool_system_prompt();
    assert!(tool.contains("read_guide") && tool.contains("'parallel-languages'"));
    for promise in [
        "lang",
        "data-papyrus-parallel",
        "leaf",
        "once per language",
        "keep",
    ] {
        assert!(PARALLEL_LANGUAGE_RULE.contains(promise), "{promise}");
    }
}

/// Issue #1443 / DET-PAP-367: the rename arm validates, records turn state
/// (last valid choice wins) and is offered only to the document's own turn.
#[test]
fn ut_pap_879_rename_document_validates_records_and_is_document_only() {
    // CONFORMANCE: REQ-PAP-369 / UT-PAP-879
    // COUNTEREXAMPLE: an empty, multi-line or over-long title is recorded, the
    // current title is recorded as a change, an earlier choice survives a later
    // one, or helpers are offered the rename.
    let rename = |title: serde_json::Value| call("rename_document", json!({ "title": title }));
    let mut choice = None;
    let out = run_rename_document(
        &rename(json!("  Field notes  ")),
        Some("Draft"),
        &mut choice,
    );
    assert_eq!(choice.as_deref(), Some("Field notes"));
    assert!(
        out.starts_with("ok:") && out.contains("'Field notes'") && out.contains("'Draft'"),
        "{out}"
    );
    let long = "x".repeat(201);
    for (title, reason) in [
        ("   ", "empty"),
        (long.as_str(), "200 characters"),
        ("One\nTwo", "one line"),
        ("One\rTwo", "one line"),
    ] {
        let mut refused = None;
        let out = run_rename_document(&rename(json!(title)), Some("Draft"), &mut refused);
        assert!(out.starts_with("error:") && out.contains(reason), "{out}");
        assert!(refused.is_none());
    }
    let exactly = "y".repeat(200);
    let mut accepted = None;
    assert!(
        run_rename_document(&rename(json!(exactly)), Some("Draft"), &mut accepted)
            .starts_with("ok:")
    );
    assert_eq!(accepted.as_deref(), Some(exactly.as_str()));
    let mut none = None;
    assert!(run_rename_document(
        &call("rename_document", json!({})),
        Some("Draft"),
        &mut none
    )
    .starts_with("error:"));
    assert!(
        run_rename_document(&rename(json!(42)), Some("Draft"), &mut none).starts_with("error:")
    );
    let out = run_rename_document(&rename(json!(" Draft ")), Some("Draft"), &mut none);
    assert!(out.contains("already called 'Draft'"), "{out}");
    assert!(none.is_none());
    // The last valid choice wins; choosing the current title again clears it.
    let mut last = None;
    run_rename_document(&rename(json!("First")), Some("Draft"), &mut last);
    run_rename_document(&rename(json!("Second")), Some("Draft"), &mut last);
    assert_eq!(last.as_deref(), Some("Second"));
    assert!(
        run_rename_document(&rename(json!("Second")), Some("Draft"), &mut last)
            .contains("already called")
    );
    run_rename_document(&rename(json!("Draft")), Some("Draft"), &mut last);
    assert!(last.is_none());
    // Outside a document turn there is nothing to rename.
    let mut outside = None;
    assert!(run_rename_document(&rename(json!("X")), None, &mut outside).starts_with("error:"));
    assert!(outside.is_none());
    // Catalogue: the document turn offers it with exactly `title`; helpers do not.
    let spec = tool_specs()
        .into_iter()
        .find(|s| s.name == "rename_document")
        .expect("offered");
    assert_eq!(spec.parameters["required"], json!(["title"]));
    assert_eq!(spec.parameters["additionalProperties"], json!(false));
    assert_eq!(spec.parameters["properties"].as_object().unwrap().len(), 1);
    assert!(!helper_tool_specs()
        .iter()
        .any(|s| s.name == "rename_document"));
    assert!(live_document_mutation_effect("rename_document"));
    assert!(is_write_tool("rename_document"));
}

/// UT-PAP-1257 (DET-PAP-494, issue #2372): `create_document` schema, scope
/// gating, progressive discovery, explicit-only prompt rule, and validation.
#[tokio::test]
async fn ut_pap_1257_create_document_schema_gating_and_validation() {
    // CONFORMANCE: REQ-PAP-470 / UT-PAP-1257
    // COUNTEREXAMPLE: `create_document` is exposed to helpers/compose or un-deferred,
    // `null` optional fields fail OpenAI strict mode, archived or invalid sources/
    // folders/designs pass validation, or invalid titles/prompts are accepted.
    let spec = tool_specs()
        .into_iter()
        .find(|s| s.name == "create_document")
        .expect("create_document offered in document tool_specs");
    assert_eq!(spec.parameters["additionalProperties"], json!(false));
    assert_eq!(spec.parameters["required"], json!(["title", "prompt"]));
    let props = spec.parameters["properties"].as_object().unwrap();
    assert_eq!(props.len(), 7);
    for key in [
        "title",
        "prompt",
        "design",
        "folder_id",
        "attach_current_document",
        "source_document_ids",
        "source_folder_ids",
    ] {
        assert!(props.contains_key(key), "missing property {key}");
    }
    assert!(
        spec.description
            .contains("ONLY call this tool when the user explicitly asks to create a new document"),
        "{}",
        spec.description
    );
    assert!(!helper_tool_specs()
        .iter()
        .any(|s| s.name == "create_document"));
    assert!(!compose_tool_specs(true)
        .iter()
        .any(|s| s.name == "create_document"));
    assert!(live_document_mutation_effect("create_document"));
    assert!(is_write_tool("create_document"));
    assert!(local_tools::is_deferred(&spec));
    assert_eq!(
        crate::conversation_live::human_tool_label("create_document"),
        "Creating new document"
    );

    let prompt = tool_system_prompt();
    assert!(
        prompt.contains("create_document")
            && prompt.contains("ONLY when the user explicitly asks to create a new document"),
        "Rule 10 must guard create_document: {prompt}"
    );

    let all = tool_specs();
    for query in ["create document", "new document", "handoff"] {
        let mut discovered = std::collections::HashSet::new();
        let found: serde_json::Value = serde_json::from_str(&local_tools::discover(
            &call("find_tools", json!({ "query": query })),
            &all,
            &mut discovered,
        ))
        .expect("discover JSON");
        assert!(
            found["loaded_tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["name"] == "create_document"),
            "query {query:?} must discover create_document: {found}"
        );
    }

    let root = tempfile::tempdir().unwrap();
    let registry = crate::identities::IdentityRegistry::start(
        root.path(),
        crate::identities::Transport::Disabled,
    )
    .await
    .unwrap();
    let runtime = registry.current();
    let catalog = crate::designs::DesignCatalog::load(std::path::Path::new("static/designs"))
        .or_else(|_| crate::designs::DesignCatalog::load(std::path::Path::new("designs")))
        .unwrap();
    let design_key = catalog.default_design().to_string();
    let css = catalog.css(&design_key).unwrap();
    let current_meta = runtime.store.create("Origin", &design_key, css).unwrap();
    let active_src = runtime
        .store
        .create("Active source", &design_key, css)
        .unwrap();
    let archived_src = runtime
        .store
        .create("Archived source", &design_key, css)
        .unwrap();
    runtime
        .store
        .set_archived(&archived_src.id, true, None)
        .unwrap();
    let folder = runtime.folders.create(None, "Briefs").unwrap();

    // Unavailable context refuses cleanly.
    let mut choice = None;
    let out = run_create_document(
        &call("create_document", json!({ "title": "T", "prompt": "P" })),
        None,
        &mut choice,
    );
    assert!(out.starts_with("error:") && choice.is_none(), "{out}");

    let ctx = Some((&catalog, runtime.as_ref(), current_meta.id.as_str()));

    // Invalid inputs and unknown/archived resources refuse without recording turn state.
    let overlong = "x".repeat(201);
    for bad in [
        json!({ "title": "T", "prompt": "P", "extra": 1 }),
        json!({ "title": "   ", "prompt": "P" }),
        json!({ "title": overlong, "prompt": "P" }),
        json!({ "title": "Line1\nLine2", "prompt": "P" }),
        json!({ "title": "T", "prompt": "   " }),
        json!({ "title": "T", "prompt": "bad\0prompt" }),
        json!({ "title": "T", "prompt": "P", "design": "no-such-design" }),
        json!({ "title": "T", "prompt": "P", "folder_id": "no-such-folder" }),
        json!({ "title": "T", "prompt": "P", "attach_current_document": "yes" }),
        json!({ "title": "T", "prompt": "P", "source_document_ids": ["bad-id"] }),
        json!({ "title": "T", "prompt": "P", "source_document_ids": [archived_src.id.clone()] }),
        json!({ "title": "T", "prompt": "P", "source_folder_ids": ["no-such-folder"] }),
    ] {
        let mut refused = None;
        let out = run_create_document(&call("create_document", bad.clone()), ctx, &mut refused);
        assert!(
            out.starts_with("error:") && refused.is_none(),
            "{bad}: {out}"
        );
    }

    // Archived current document cannot be attached.
    let archived_origin = runtime.store.create("Old", &design_key, css).unwrap();
    runtime
        .store
        .set_archived(&archived_origin.id, true, None)
        .unwrap();
    let mut archived_choice = None;
    let out = run_create_document(
        &call(
            "create_document",
            json!({ "title": "Next", "prompt": "Write", "attach_current_document": true }),
        ),
        Some((&catalog, runtime.as_ref(), archived_origin.id.as_str())),
        &mut archived_choice,
    );
    assert!(
        out.starts_with("error:") && archived_choice.is_none(),
        "{out}"
    );

    // OpenAI strict mode sends `null` for omitted optional fields.
    let doc_count_before = runtime.store.list().unwrap().len();
    let mut strict_choice = None;
    let out = run_create_document(
        &call(
            "create_document",
            json!({
                "title": "  Strict summary  ",
                "prompt": "  Draft an executive brief.  ",
                "design": null,
                "folder_id": null,
                "attach_current_document": null,
                "source_document_ids": null,
                "source_folder_ids": null
            }),
        ),
        ctx,
        &mut strict_choice,
    );
    assert!(out.starts_with("ok:"), "{out}");
    assert_eq!(
        strict_choice,
        Some(CreatedDocumentRequest {
            title: "Strict summary".into(),
            prompt: "Draft an executive brief.".into(),
            design: None,
            folder_id: None,
            attach_current_document: false,
            source_document_ids: Vec::new(),
            source_folder_ids: Vec::new(),
        })
    );

    // Full valid call with deduplicated sources; last valid call wins; nothing written on disk.
    let out = run_create_document(
        &call(
            "create_document",
            json!({
                "title": "Final brief",
                "prompt": "Summarize the key findings.",
                "design": design_key,
                "folder_id": folder.id,
                "attach_current_document": true,
                "source_document_ids": [active_src.id.clone(), active_src.id.clone()],
                "source_folder_ids": [folder.id.clone(), folder.id.clone()]
            }),
        ),
        ctx,
        &mut strict_choice,
    );
    assert!(
        out.starts_with("ok:") && out.contains("Final brief"),
        "{out}"
    );
    assert_eq!(
        strict_choice,
        Some(CreatedDocumentRequest {
            title: "Final brief".into(),
            prompt: "Summarize the key findings.".into(),
            design: Some(design_key),
            folder_id: Some(folder.id.clone()),
            attach_current_document: true,
            source_document_ids: vec![active_src.id],
            source_folder_ids: vec![folder.id],
        })
    );
    assert_eq!(
        runtime.store.list().unwrap().len(),
        doc_count_before,
        "run_create_document must not write to disk mid-turn"
    );
}

/// UT-PAP-1260 (DET-PAP-495, issue #2380): schema, gating, discovery, Rule 10,
/// labels, and validation for `find_library_documents`, `attach_library_source`,
/// and `open_document`.
#[tokio::test]
async fn ut_pap_1260_existing_document_tools_schema_and_validation() {
    // CONFORMANCE: REQ-PAP-471 / UT-PAP-1260
    // COUNTEREXAMPLE: `find_library_documents`, `attach_library_source`, or `open_document`
    // leaks to helpers/compose, self/archived/read-only/busy targets pass validation with a
    // prompt, background mode succeeds without a prompt, or disk state changes during tool execution.
    let all = tool_specs();
    for name in [
        "find_library_documents",
        "attach_library_source",
        "open_document",
    ] {
        let spec = all
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("{name} missing from tool_specs"));
        assert_eq!(
            spec.parameters["additionalProperties"],
            json!(false),
            "{name}"
        );
        assert!(local_tools::is_deferred(spec), "{name} must be deferred");
        assert!(
            !helper_tool_specs().iter().any(|s| s.name == name),
            "{name} excluded from helpers"
        );
        assert!(
            !compose_tool_specs(true).iter().any(|s| s.name == name),
            "{name} excluded from compose"
        );
    }

    let find_spec = all
        .iter()
        .find(|s| s.name == "find_library_documents")
        .unwrap();
    assert_eq!(find_spec.parameters["required"], json!([]));
    assert!(!live_document_mutation_effect("find_library_documents"));
    assert!(!is_write_tool("find_library_documents"));
    assert_eq!(
        crate::conversation_live::human_tool_label("find_library_documents"),
        "Looking up library documents"
    );

    let attach_spec = all
        .iter()
        .find(|s| s.name == "attach_library_source")
        .unwrap();
    assert_eq!(attach_spec.parameters["required"], json!([]));
    assert!(attach_spec
        .description
        .contains("ONLY call this tool when the user explicitly asks"));
    assert!(live_document_mutation_effect("attach_library_source"));
    assert!(is_write_tool("attach_library_source"));
    assert_eq!(
        crate::conversation_live::human_tool_label("attach_library_source"),
        "Attaching library sources"
    );

    let open_spec = all.iter().find(|s| s.name == "open_document").unwrap();
    assert_eq!(open_spec.parameters["required"], json!(["document_id"]));
    assert_eq!(
        open_spec.parameters["properties"]["mode"]["enum"],
        json!(["open", "background"])
    );
    assert!(open_spec
        .description
        .contains("ONLY call this tool when the user explicitly asks"));
    assert!(live_document_mutation_effect("open_document"));
    assert!(is_write_tool("open_document"));
    assert_eq!(
        crate::conversation_live::human_tool_label("open_document"),
        "Opening another document"
    );

    let prompt = tool_system_prompt();
    for clause in [
        "find_library_documents",
        "attach_library_source",
        "open_document",
        "mode=\"background\"",
    ] {
        assert!(
            prompt.contains(clause),
            "Rule 10 missing {clause}: {prompt}"
        );
    }

    for (query, expected_tool) in [
        ("find documents", "find_library_documents"),
        ("attach source", "attach_library_source"),
        ("open document", "open_document"),
        ("background document", "open_document"),
    ] {
        let mut discovered = std::collections::HashSet::new();
        let found: serde_json::Value = serde_json::from_str(&local_tools::discover(
            &call("find_tools", json!({ "query": query })),
            &all,
            &mut discovered,
        ))
        .expect("discover JSON");
        assert!(
            found["loaded_tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["name"] == expected_tool),
            "query {query:?} must discover {expected_tool}: {found}"
        );
    }

    let root = tempfile::tempdir().unwrap();
    let registry = crate::identities::IdentityRegistry::start(
        root.path(),
        crate::identities::Transport::Disabled,
    )
    .await
    .unwrap();
    let runtime = registry.current();
    let catalog = crate::designs::DesignCatalog::load(std::path::Path::new("static/designs"))
        .or_else(|_| crate::designs::DesignCatalog::load(std::path::Path::new("designs")))
        .unwrap();
    let design_key = catalog.default_design().to_string();
    let css = catalog.css(&design_key).unwrap();

    let origin = runtime
        .store
        .create("Current Plan", &design_key, css)
        .unwrap();
    let parent_folder = runtime.folders.create(None, "Projects").unwrap();
    let child_folder = runtime
        .folders
        .create(Some(&parent_folder.id), "Q4")
        .unwrap();

    let mut placed_ids = Vec::new();
    for idx in 1..=6 {
        let meta = runtime
            .store
            .create(&format!("Target Note {idx}"), &design_key, css)
            .unwrap();
        if idx <= 3 {
            runtime
                .folders
                .assign(&meta.id, Some(&child_folder.id))
                .unwrap();
        }
        placed_ids.push(meta.id);
    }
    let target_editable = placed_ids[0].clone();
    let target_extra = placed_ids[1].clone();
    let archived_doc = runtime
        .store
        .create("Archived Memo", &design_key, css)
        .unwrap();
    runtime
        .store
        .set_archived(&archived_doc.id, true, None)
        .unwrap();
    let immutable_doc = runtime
        .store
        .create("Waiting ReadOnly", &design_key, css)
        .unwrap();
    runtime
        .store
        .set_waiting_drop(
            &immutable_doc.id,
            Some(crate::document_store::model::DocumentDropWait {
                drop_id: "drop-test-1".into(),
                recipient_label: "Alice".into(),
                sent_at: crate::store::now_rfc3339(),
                edit_mode: "free".into(),
                expires_ms: 9_999_999_999_999,
            }),
        )
        .unwrap();

    let ctx = Some((runtime.as_ref(), origin.id.as_str()));

    // find_library_documents: unavailable ctx & bad args
    assert!(
        run_find_library_documents(&call("find_library_documents", json!({})), None)
            .starts_with("error:")
    );
    assert!(run_find_library_documents(
        &call("find_library_documents", json!({ "extra": 1 })),
        ctx
    )
    .starts_with("error:"));

    // Uncapped return with folder paths, strict-mode nulls, editability flags
    let found_all: serde_json::Value = serde_json::from_str(&run_find_library_documents(
        &call(
            "find_library_documents",
            json!({ "query": null, "folder_id": null, "include_archived": null }),
        ),
        ctx,
    ))
    .unwrap();
    assert_eq!(found_all["current_document_id"], origin.id);
    let docs = found_all["documents"].as_array().unwrap();
    assert!(docs.len() >= 8, "no artificial cap: {found_all}");
    assert!(!docs.iter().any(|d| d["document_id"] == archived_doc.id));
    let ro = docs
        .iter()
        .find(|d| d["document_id"] == immutable_doc.id)
        .unwrap();
    assert_eq!(ro["editable"], false);
    assert_eq!(ro["read_only_reason"], "waiting_for_drop");
    let nested = docs
        .iter()
        .find(|d| d["document_id"] == target_editable)
        .unwrap();
    assert_eq!(nested["folder_id"], child_folder.id);
    assert_eq!(nested["folder_path"], "Projects / Q4");
    assert_eq!(nested["editable"], true);

    let found_arch: serde_json::Value = serde_json::from_str(&run_find_library_documents(
        &call(
            "find_library_documents",
            json!({ "query": "Archived", "include_archived": true }),
        ),
        ctx,
    ))
    .unwrap();
    assert_eq!(found_arch["documents"].as_array().unwrap().len(), 1);
    assert_eq!(found_arch["documents"][0]["read_only_reason"], "archived");

    // attach_library_source validation, merge/dedup, and zero disk writes
    let mut pending_attach = None;
    assert!(run_attach_library_source(
        &call("attach_library_source", json!({})),
        None,
        &mut pending_attach
    )
    .starts_with("error:"));
    for bad in [
        json!({ "extra": 1 }),
        json!({}),
        json!({ "source_document_ids": null, "source_folder_ids": null }),
        json!({ "source_document_ids": [origin.id.clone()] }),
        json!({ "source_document_ids": [archived_doc.id.clone()] }),
        json!({ "source_document_ids": ["no-such-doc"] }),
        json!({ "source_folder_ids": ["no-such-folder"] }),
    ] {
        let mut refused = None;
        let out = run_attach_library_source(
            &call("attach_library_source", bad.clone()),
            ctx,
            &mut refused,
        );
        assert!(
            out.starts_with("error:") && refused.is_none(),
            "{bad}: {out}"
        );
    }
    let out1 = run_attach_library_source(
        &call(
            "attach_library_source",
            json!({ "source_document_ids": [target_editable.clone(), target_editable.clone()], "source_folder_ids": null }),
        ),
        ctx,
        &mut pending_attach,
    );
    let out2 = run_attach_library_source(
        &call(
            "attach_library_source",
            json!({ "source_document_ids": [target_editable.clone(), target_extra.clone()], "source_folder_ids": [child_folder.id.clone()] }),
        ),
        ctx,
        &mut pending_attach,
    );
    assert!(out1.starts_with("ok:") && out2.starts_with("ok:"));
    assert_eq!(
        pending_attach,
        Some(AttachLibrarySourcesRequest {
            source_document_ids: vec![target_editable.clone(), target_extra.clone()],
            source_folder_ids: vec![child_folder.id.clone()],
        })
    );
    assert!(
        runtime.sources.list(&origin.id).unwrap().sources.is_empty(),
        "run_attach_library_source must not write to disk mid-turn"
    );

    // open_document validation, busy check, read-only check, null handling, last wins
    let tracker = crate::conversation_live::LiveConversationTracker::default();
    let mut pending_open = None;
    for bad in [
        json!({ "document_id": target_editable.clone(), "extra": 1 }),
        json!({ "document_id": origin.id.clone() }),
        json!({ "document_id": "missing-id" }),
        json!({ "document_id": archived_doc.id.clone() }),
        json!({ "document_id": target_editable.clone(), "mode": "sideways" }),
        json!({ "document_id": target_editable.clone(), "mode": "background" }),
        json!({ "document_id": target_editable.clone(), "mode": "background", "prompt": "   " }),
        json!({ "document_id": target_editable.clone(), "prompt": "bad\0prompt" }),
        json!({ "document_id": immutable_doc.id.clone(), "prompt": "Edit this" }),
        json!({ "document_id": target_editable.clone(), "source_document_ids": [target_editable.clone()] }),
        json!({ "document_id": target_editable.clone(), "source_document_ids": [archived_doc.id.clone()] }),
        json!({ "document_id": target_editable.clone(), "source_folder_ids": ["no-such-folder"] }),
    ] {
        let mut refused = None;
        let out = run_open_document(
            &call("open_document", bad.clone()),
            ctx,
            Some(&tracker),
            &mut refused,
        );
        assert!(
            out.starts_with("error:") && refused.is_none(),
            "{bad}: {out}"
        );
    }

    // Active turn on target refuses prompt injection cleanly
    tracker.begin_turn(
        &runtime.fingerprint,
        &target_editable,
        "live-turn-1",
        papyrus_companion::ConversationSendOrigin::Composer,
        "Busy turn",
        None,
    );
    let mut busy_refused = None;
    let busy_out = run_open_document(
        &call(
            "open_document",
            json!({ "document_id": target_editable.clone(), "prompt": "Wait please", "mode": "background" }),
        ),
        ctx,
        Some(&tracker),
        &mut busy_refused,
    );
    assert!(
        busy_out.starts_with("error:") && busy_refused.is_none(),
        "{busy_out}"
    );
    tracker.finish_if_active(&runtime.fingerprint, &target_editable, "live-turn-1", false);

    // Immutable doc can still open WITHOUT a prompt
    let ro_open = run_open_document(
        &call(
            "open_document",
            json!({ "document_id": immutable_doc.id.clone(), "prompt": null, "mode": null }),
        ),
        ctx,
        Some(&tracker),
        &mut pending_open,
    );
    assert!(ro_open.starts_with("ok:"), "{ro_open}");

    // Last valid call wins; strict-mode nulls accepted; no disk changes
    let bg_out = run_open_document(
        &call(
            "open_document",
            json!({
                "document_id": target_editable.clone(),
                "prompt": "  Add the Q4 summary.  ",
                "mode": "background",
                "attach_current_document": true,
                "source_document_ids": [target_extra.clone(), target_extra.clone()],
                "source_folder_ids": null
            }),
        ),
        ctx,
        Some(&tracker),
        &mut pending_open,
    );
    assert!(bg_out.starts_with("ok:"), "{bg_out}");
    assert_eq!(
        pending_open,
        Some(OpenDocumentRequest {
            document_id: target_editable.clone(),
            title: "Target Note 1".into(),
            prompt: Some("Add the Q4 summary.".into()),
            mode: OpenDocumentMode::Background,
            attach_current_document: true,
            source_document_ids: vec![target_extra],
            source_folder_ids: Vec::new(),
        })
    );
    assert!(
        runtime
            .sources
            .list(&target_editable)
            .unwrap()
            .sources
            .is_empty(),
        "run_open_document must not write to disk mid-turn"
    );
}

/// UT-PAP-990 (DET-PAP-409, issue #1533): every authoring instruction teaches
/// the document-to-conversation interaction, beside the state rule.
#[test]
fn ut_pap_990_every_authoring_prompt_teaches_the_document_chat_interaction() {
    // CONFORMANCE: REQ-PAP-406 / UT-PAP-990
    // COUNTEREXAMPLE: One provider path omits the rule, so its model waits for
    // the turn in the page or records the outcome in markup.
    use crate::authoring::prompt::{DOCUMENT_CHAT_RULE, DOCUMENT_STATE_RULE};
    for promise in [
        "papyrus.chat.send(text)",
        "click handler",
        "never call it on load, from a timer",
        "resolves as soon as the request is sent",
        "no-user-gesture",
        "chat-busy",
        "Never wait for the turn's outcome",
        "papyrus.state.get() when the page loads",
        "set_document_state",
    ] {
        assert!(
            DOCUMENT_CHAT_RULE.contains(promise),
            "the rule says {promise:?}"
        );
    }
    let document = doc("<p>Body</p>");
    let whole = build_request(&document, "write something", None).system;
    let tool = tool_system_prompt();
    let openai = crate::llm::openai::prompt::openai_tool_system_prompt();
    let guide_state = crate::authoring::guides::guide_for("interactive-state", false).unwrap();
    for (name, prompt) in [
        ("whole-document", &whole),
        ("guide:interactive-state", &guide_state),
        ("OpenAI", &openai),
    ] {
        assert_eq!(
            prompt.matches(DOCUMENT_CHAT_RULE).count(),
            1,
            "{name} carries the rule once"
        );
        let state = prompt
            .find(DOCUMENT_STATE_RULE)
            .expect("state rule present");
        let chat = prompt.find(DOCUMENT_CHAT_RULE).expect("chat rule present");
        assert!(
            chat > state,
            "{name} puts the chat rule after the state rule"
        );
    }
    assert!(
        tool.contains("read_guide")
            && tool.contains("'interactive-state'")
            && tool.contains("set_document_state")
    );
    let spec = tool_specs()
        .into_iter()
        .find(|spec| spec.name == "set_document_state")
        .expect("set_document_state is offered");
    assert!(spec.description.contains("written when this turn finishes"));
    assert!(spec.description.contains("papyrus.state.get()"));
}

#[test]
fn ut_pap_1195_guides_and_compact_opening_prompt() {
    // CONFORMANCE: REQ-PAP-455 / UT-PAP-1195
    // COUNTEREXAMPLE: a guide omits shared rules or adapts wrong crop copy,
    // invalid topics pass, or inline deferred rule bodies bloat tool_system_prompt().
    use crate::authoring::guides;
    let spec = guides::spec();
    assert_eq!(spec.name, "read_guide");
    assert_eq!(spec.parameters["additionalProperties"], json!(false));
    assert_eq!(spec.parameters["required"], json!(["topic"]));
    assert_eq!(
        spec.parameters["properties"]["topic"]["enum"],
        json!(guides::TOPICS)
    );

    let media_hosted = guides::dispatch(
        &call("read_guide", json!({"topic": "images-and-media"})),
        false,
    );
    let media_local = guides::dispatch(
        &call("read_guide", json!({"topic": "images-and-media"})),
        true,
    );
    assert!(media_hosted.contains("Where cut_and_paste is available"));
    assert!(media_local.contains("cut_and_paste works only when this document contains"));
    assert!(!media_local.contains("Where cut_and_paste is available"));
    for bad in [
        json!({}),
        json!({"topic": "unknown"}),
        json!({"topic": "parallel-languages", "extra": 1}),
    ] {
        let out = guides::dispatch(&call("read_guide", bad), false);
        assert!(
            out.starts_with("error:") && out.contains("interactive-state"),
            "{out}"
        );
    }

    let prompt = tool_system_prompt();
    assert!(
        prompt.len() < 6144,
        "compact opening prompt was {} bytes",
        prompt.len()
    );
    assert!(!prompt.contains(DOCUMENT_STATE_RULE));
    assert!(!prompt.contains(PARALLEL_LANGUAGE_RULE));
    assert!(prompt.contains("find_tools") && prompt.contains("call_tool"));
    let opening_json = serde_json::to_string(
        &local_tools::opening("llamacpp/qwen", &tool_specs())
            .iter()
            .map(|s| json!({"name": s.name, "description": s.description, "parameters": s.parameters}))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        opening_json.len() < 20_000,
        "opening local tool_specs JSON too large: {}",
        opening_json.len()
    );
    let specs_json = serde_json::to_string(
        &tool_specs()
            .iter()
            .map(|s| json!({"name": s.name, "description": s.description, "parameters": s.parameters}))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        specs_json.len() < 32_000,
        "tool_specs JSON too large: {}",
        specs_json.len()
    );
}

/// UT-PAP-1034 (REQ-PAP-414, DET-PAP-419, issue #1687).
#[tokio::test]
async fn ut_pap_1034_empty_answer_retried_once_then_noted() {
    // CONFORMANCE: REQ-PAP-414 / UT-PAP-1034
    // COUNTEREXAMPLE: a question ends with an empty reply and nothing for the
    // author to see, or the extra request repeats more than once.
    use crate::authoring::turn::{EMPTY_ANSWER_PROMPT, EMPTY_ANSWER_REPLY};
    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let body = "<h1>Title</h1>\n<p>The audit found 17 missing invoices.</p>".to_string();
    let read = || {
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "r1".into(),
            name: "find_in_document".into(),
            arguments: json!({ "query": "missing invoices" }),
            meta: None,
        }]))
    };
    let prompts = |client: &ScriptedClient| {
        client
            .requests()
            .iter()
            .flatten()
            .filter(|m| matches!(m, ToolMessage::User(text) if text == EMPTY_ANSWER_PROMPT))
            .count()
    };
    async fn run(
        client: &ScriptedClient,
        specs: &[ToolSpec],
        body: &str,
        first: ToolChatStep,
        no_skills: &PluginAuthoringSnapshot,
    ) -> ToolLoopResult {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        run_tool_loop(
            client,
            vec![ToolMessage::User("How many invoices were missing?".into())],
            specs,
            body.to_string(),
            first,
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            no_skills,
        )
        .await
        .expect("turn completes")
    }

    // (a) empty, then an answer: one extra request, the answer is the reply.
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message(String::new()),
        ToolChatResponse::Message("17".into()),
    ]);
    let result = run(&client, &specs, &body, read(), &no_skills).await;
    assert_eq!(result.reply, "17");
    assert_eq!(prompts(&client), 1);
    assert_eq!(tools::strip_anchors(&result.body), body);

    // (b) empty twice: exactly one extra request, then the plain note.
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message(String::new()),
        ToolChatResponse::Message(String::new()),
        ToolChatResponse::Message("never asked for".into()),
    ]);
    let result = run(&client, &specs, &body, read(), &no_skills).await;
    assert_eq!(result.reply, EMPTY_ANSWER_REPLY);
    assert!(!result.interrupted);
    assert_eq!(prompts(&client), 1);

    // (c) whitespace counts as empty, also as the opening answer.
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("17".into())]);
    let result = run(
        &client,
        &specs,
        &body,
        ToolChatStep::unmeasured(ToolChatResponse::Message(" \n\t ".into())),
        &no_skills,
    )
    .await;
    assert_eq!(result.reply, "17");
    assert_eq!(prompts(&client), 1);

    // (d) a turn that edited the document and ends empty is a success
    // without prose: no extra request.
    let client = ScriptedClient::with_tools(vec![ToolChatResponse::Message(String::new())]);
    let edit = ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
        id: "e1".into(),
        name: "replace_element".into(),
        arguments: json!({ "id": "p2", "html": "<p>Revised</p>" }),
        meta: None,
    }]));
    let result = run(&client, &specs, &body, edit, &no_skills).await;
    assert!(result.reply.is_empty());
    assert_eq!(prompts(&client), 0);
}

#[tokio::test]
async fn it_pap_382_generate_illustration_tool_gating_privacy_and_embedding() {
    // CONFORMANCE: REQ-PAP-439 / IT-PAP-382
    // COUNTEREXAMPLE: generate_illustration is advertised when off, a local writing
    // session contacts the backend without consent, denied consent still triggers
    // backend execution, or a returned handle cannot be reused in edit_handle /
    // reference_handles.
    use crate::illustrations::consent::IllustrationConsentDecision;
    use crate::illustrations::{
        IllustrationBackend, IllustrationError, IllustrationRequest, IllustrationResult,
    };
    use crate::tool_controls::{
        IllustrationProvider, IllustrationSettings, ToolSettings, ToolSettingsStore,
    };
    use std::sync::{Arc, Mutex};

    struct MockIllustrationBackend {
        calls: Mutex<Vec<IllustrationRequest>>,
        png: Vec<u8>,
    }

    #[async_trait::async_trait]
    impl IllustrationBackend for MockIllustrationBackend {
        async fn generate(
            &self,
            request: &IllustrationRequest,
        ) -> Result<IllustrationResult, IllustrationError> {
            self.calls.lock().unwrap().push(request.clone());
            Ok(IllustrationResult {
                bytes: self.png.clone(),
                model_id: "gemini-3-pro-image".into(),
                provider: IllustrationProvider::Gemini,
            })
        }
    }

    fn last_tool_result(client: &ScriptedClient) -> String {
        client
            .requests()
            .last()
            .unwrap()
            .iter()
            .rev()
            .find_map(|msg| match msg {
                ToolMessage::ToolResult { content, .. } => Some(content.clone()),
                _ => None,
            })
            .unwrap()
    }

    fn make_png(rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(6, 6, image::Rgba(rgba));
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    // 1. Helper catalogue never exposes generate_illustration, and main catalogue
    // only adds generate_illustration_tool_spec when enabled.
    assert!(!helper_tool_specs()
        .iter()
        .any(|s| s.name == "generate_illustration"));
    assert!(!tool_specs()
        .iter()
        .any(|s| s.name == "generate_illustration"));

    let temp = tempfile::tempdir().unwrap();
    let settings_store = ToolSettingsStore::open(temp.path());
    let models = crate::model_registry::ModelRegistry::fixed(vec![]);
    let sources = crate::local_sources::LocalSourceStore::new(temp.path().to_path_buf());
    let consent = sources.illustrations();
    let plugins = PluginAuthoringSnapshot::default();
    let specs = vec![crate::authoring::generate_illustration_tool_spec()];
    let doc_id = "doc-illustrations";
    let png = make_png([30, 140, 210, 255]);
    let backend = Arc::new(MockIllustrationBackend {
        calls: Mutex::new(Vec::new()),
        png: png.clone(),
    });

    // 2. Mid-turn disable refusal: enabled == Some(false) blocks execution without calling backend.
    settings_store
        .put(ToolSettings {
            illustrations: IllustrationSettings {
                enabled: Some(false),
                provider: IllustrationProvider::Gemini,
            },
            ..ToolSettings::default()
        })
        .unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let disabled_client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("ok".into())]);
    let disabled_run = turn::run_conversation_tool_loop(
        &disabled_client,
        vec![ToolMessage::User("draw".into())],
        &specs,
        "<p id=\"p1\">Hello</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "generate_illustration",
            json!({ "prompt": "A lighthouse", "alt": "Lighthouse" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        None,
        None,
        None,
        None,
        false,
        None,
        None,
        None,
        Some(IllustrationContext {
            tool_settings: &settings_store,
            models: &models,
            consent,
            document_id: doc_id,
            turn_id: "t-disabled",
            writing_provider: "anthropic",
            writing_model_label: "Anthropic",
            backend_override: Some(backend.clone()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(backend.calls.lock().unwrap().len(), 0);
    assert!(last_tool_result(&disabled_client).contains("turned off"));
    assert!(!disabled_run.body.contains("data:image/"));

    // 3. Local provider refusal when no local runtime is installed (never falls back to Gemini).
    settings_store
        .put(ToolSettings {
            illustrations: IllustrationSettings {
                enabled: Some(true),
                provider: IllustrationProvider::Local,
            },
            ..ToolSettings::default()
        })
        .unwrap();
    let local_refused_client =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message("ok".into())]);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    turn::run_conversation_tool_loop(
        &local_refused_client,
        vec![ToolMessage::User("draw".into())],
        &specs,
        "<p id=\"p1\">Hello</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "generate_illustration",
            json!({ "prompt": "A lighthouse", "alt": "Lighthouse" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        None,
        None,
        None,
        None,
        false,
        None,
        None,
        None,
        Some(IllustrationContext {
            tool_settings: &settings_store,
            models: &models,
            consent,
            document_id: doc_id,
            turn_id: "t-local-unavail",
            writing_provider: "mistralrs",
            writing_model_label: "Gemma 4 31B",
            backend_override: None,
        }),
    )
    .await
    .unwrap();
    assert!(last_tool_result(&local_refused_client).contains("not installed yet"));

    // 4. Local-writing cloud privacy gate: Deny fails closed without backend egress.
    settings_store
        .put(ToolSettings {
            illustrations: IllustrationSettings {
                enabled: Some(true),
                provider: IllustrationProvider::Gemini,
            },
            ..ToolSettings::default()
        })
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let deny_client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("ok".into())]);
    let consent_deny_task = async {
        while let Some(ev) = rx.recv().await {
            if ev["type"] == "illustration_cloud_consent_required" {
                consent
                    .decide_consent(
                        doc_id,
                        ev["request_id"].as_str().unwrap(),
                        IllustrationConsentDecision::Deny,
                    )
                    .unwrap();
                break;
            }
        }
    };
    let loop_fut = async {
        let tx = tx;
        let res = turn::run_conversation_tool_loop(
            &deny_client,
            vec![ToolMessage::User("draw".into())],
            &specs,
            "<p id=\"p1\">Hello</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "generate_illustration",
                json!({ "prompt": "A harbor", "alt": "Harbor" }),
            )])),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &plugins,
            None,
            false,
            None,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
            Some(IllustrationContext {
                tool_settings: &settings_store,
                models: &models,
                consent,
                document_id: doc_id,
                turn_id: "t-deny",
                writing_provider: "mistralrs",
                writing_model_label: "Gemma 4 31B",
                backend_override: Some(backend.clone()),
            }),
        )
        .await;
        drop(tx);
        res
    };
    let (_, denied_res) = tokio::join!(consent_deny_task, loop_fut);
    denied_res.unwrap();
    assert_eq!(backend.calls.lock().unwrap().len(), 0);
    assert!(last_tool_result(&deny_client).contains("did not approve"));

    // 5. Local-writing privacy gate: Once prompts again on second call; Chat persists across calls,
    // emits progress stages in order, embeds PNG, and passes embedded bytes into edit_handle & reference_handles.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    // First test Once -> embeds first image, then verify a second call still prompts until Chat is granted.
    let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    let once_client = ScriptedClient::with_tools(vec![ToolChatResponse::Message("step1".into())]);
    let mut consent_prompts = 0usize;
    let first_consent = async {
        let mut stages = Vec::new();
        while let Some(ev) = rx1.recv().await {
            if ev["type"] == "illustration_cloud_consent_required" {
                consent_prompts += 1;
                consent
                    .decide_consent(
                        doc_id,
                        ev["request_id"].as_str().unwrap(),
                        IllustrationConsentDecision::Once,
                    )
                    .unwrap();
            } else if ev["type"] == "illustration_progress" {
                stages.push(ev["stage"].as_str().unwrap().to_owned());
                if ev["stage"] == "done" {
                    break;
                }
            }
        }
        (consent_prompts, stages)
    };
    let first_fut = async {
        let tx1 = tx1;
        let res = turn::run_conversation_tool_loop(
            &once_client,
            vec![ToolMessage::User("draw harbor".into())],
            &specs,
            "<p id=\"p1\">Hello</p>".into(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "generate_illustration",
                json!({ "prompt": "Editorial watercolor harbor", "alt": "Harbor", "aspect_ratio": "3:2" }),
            )])),
            &tx1,
            test_loop_config(),
            false,
            &[],
            &[],
            &plugins,
            None,
            false,
            None,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
            Some(IllustrationContext {
                tool_settings: &settings_store,
                models: &models,
                consent,
                document_id: doc_id,
                turn_id: "t-once",
                writing_provider: "mistralrs",
                writing_model_label: "Gemma 4 31B",
                backend_override: Some(backend.clone()),
            }),
        )
        .await;
        drop(tx1);
        res
    };
    let ((prompts_seen, stages), first_res) = tokio::join!(first_consent, first_fut);
    assert_eq!(prompts_seen, 1);
    assert_eq!(stages, vec!["generating", "embedding", "done"]);
    let first_outcome = first_res.unwrap();
    let tool_reply = last_tool_result(&once_client);
    assert!(tool_reply.starts_with("ok: inserted image papyrus-image:"));
    let handle = tool_reply
        .split("papyrus-image:")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(handle.len(), 16);
    assert!(first_outcome.body.contains("data:image/png;base64,"));

    // Second turn with local writing model still prompts (because Once did not persist),
    // grants Chat, then a third call runs with zero additional consent prompts and reuses
    // edit_handle + reference_handles from the embedded document image.
    let second_client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Calls(vec![call(
            "generate_illustration",
            json!({
                "prompt": "Add morning fog matching first illustration",
                "alt": "Harbor fog",
                "reference_handles": [handle.clone()]
            }),
        )]),
        ToolChatResponse::Message("done".into()),
    ]);
    let second_consent = async {
        let mut prompts = 0usize;
        let mut done_count = 0usize;
        while let Some(ev) = rx.recv().await {
            if ev["type"] == "illustration_cloud_consent_required" {
                prompts += 1;
                consent
                    .decide_consent(
                        doc_id,
                        ev["request_id"].as_str().unwrap(),
                        IllustrationConsentDecision::Chat,
                    )
                    .unwrap();
            } else if ev["type"] == "illustration_progress" && ev["stage"] == "done" {
                done_count += 1;
                if done_count == 2 {
                    break;
                }
            }
        }
        prompts
    };
    let second_fut = async {
        let tx = tx;
        let res = turn::run_conversation_tool_loop(
            &second_client,
            vec![ToolMessage::User("revise and add another".into())],
            &specs,
            first_outcome.body.clone(),
            ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
                "generate_illustration",
                json!({
                    "prompt": "Warm sunset over the harbor",
                    "alt": "Sunset harbor",
                    "edit_handle": handle.clone(),
                    "reference_handles": [handle.clone()]
                }),
            )])),
            &tx,
            test_loop_config(),
            false,
            &[],
            &[],
            &plugins,
            None,
            false,
            None,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
            Some(IllustrationContext {
                tool_settings: &settings_store,
                models: &models,
                consent,
                document_id: doc_id,
                turn_id: "t-chat",
                writing_provider: "ollama",
                writing_model_label: "Local Ollama",
                backend_override: Some(backend.clone()),
            }),
        )
        .await;
        drop(tx);
        res
    };
    let (second_prompts, second_res) = tokio::join!(second_consent, second_fut);
    second_res.unwrap();
    assert_eq!(second_prompts, 1, "Chat decision pre-approves third call");

    // 6. Cloud writing model skips local privacy prompt entirely.
    let (tx_cloud, mut rx_cloud) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    consent.revoke_document(doc_id);
    let cloud_client =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message("cloud ok".into())]);
    turn::run_conversation_tool_loop(
        &cloud_client,
        vec![ToolMessage::User("draw".into())],
        &specs,
        "<p id=\"p1\">Hello</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "generate_illustration",
            json!({ "prompt": "Cloud illustration", "alt": "Cloud" }),
        )])),
        &tx_cloud,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        None,
        None,
        None,
        None,
        false,
        None,
        None,
        None,
        Some(IllustrationContext {
            tool_settings: &settings_store,
            models: &models,
            consent,
            document_id: doc_id,
            turn_id: "t-cloud",
            writing_provider: "anthropic",
            writing_model_label: "Anthropic",
            backend_override: Some(backend.clone()),
        }),
    )
    .await
    .unwrap();
    let cloud_events: Vec<_> = std::iter::from_fn(|| rx_cloud.try_recv().ok()).collect();
    assert!(!cloud_events
        .iter()
        .any(|e| e["type"] == "illustration_cloud_consent_required"));

    let calls = backend.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(calls[1].edit_image.is_some());
    assert_eq!(calls[1].reference_images.len(), 1);
    assert_eq!(calls[2].reference_images.len(), 1);
    assert_eq!(calls[1].edit_image.as_ref().unwrap().bytes, png);
}

fn empty_report_with_diagnostics(
    diagnostics: Vec<crate::canvas_inspect::ScriptDiagnostic>,
) -> crate::canvas_inspect::InspectReport {
    use crate::canvas_inspect::{InspectReport, Rect};
    let total = diagnostics.iter().map(|d| d.count as usize).sum();
    InspectReport {
        viewport: Rect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        },
        document_height: 600.0,
        elements: vec![],
        truncated: false,
        total: 0,
        clamped: false,
        moved: false,
        script_diagnostics: diagnostics,
        script_diagnostics_total: total,
        script_diagnostics_truncated: false,
    }
}

#[tokio::test]
async fn it_pap_404_inspect_viewport_surfaces_and_omits_script_diagnostics() {
    // CONFORMANCE: REQ-PAP-454 / IT-PAP-404
    // COUNTEREXAMPLE: inspect_viewport omits populated script_diagnostics or leaks empty diagnostic fields into JSON.
    use crate::canvas_inspect::{
        CanvasInspectStore, DiagnosticKind, DiagnosticLevel, ScriptDiagnostic,
    };
    let store = CanvasInspectStore::new();
    let specs = model_tools::compose_tool_specs(false);
    let client = ScriptedClient::with_tools(vec![
        ToolChatResponse::Calls(vec![call("inspect_viewport", json!({}))]),
        ToolChatResponse::Message("Checked.".into()),
    ]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let inspect = InspectContext {
        store: &store,
        screenshot: None,
        document_id: "doc-diag",
        turn_id: "turn-diag",
        auto_verify_scripts: false,
    };
    let plugins = PluginAuthoringSnapshot::default();
    let loop_run = run_tool_loop_with_sources(
        &client,
        vec![ToolMessage::User("inspect".into())],
        &specs,
        "<p>hi</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "inspect_viewport",
            json!({}),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(inspect),
        None,
        None,
        false,
        None,
    );
    let resolver = async {
        let mut call_index = 0usize;
        while let Some(ev) = rx.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let req_id = ev["request_id"].as_str().unwrap();
                call_index += 1;
                let report = if call_index == 1 {
                    empty_report_with_diagnostics(vec![
                        ScriptDiagnostic {
                            level: DiagnosticLevel::Error,
                            kind: DiagnosticKind::Exception,
                            message: "ReferenceError: missingFn is not defined".into(),
                            line: Some(3),
                            column: Some(5),
                            stack: None,
                            count: 1,
                        },
                        ScriptDiagnostic {
                            level: DiagnosticLevel::Warn,
                            kind: DiagnosticKind::Console,
                            message: "deprecated helper".into(),
                            line: None,
                            column: None,
                            stack: None,
                            count: 2,
                        },
                    ])
                } else {
                    empty_report_with_diagnostics(vec![])
                };
                store.resolve("doc-diag", req_id, Ok(report)).unwrap();
                if call_index == 2 {
                    break;
                }
            }
        }
    };
    let (result, _) = tokio::join!(loop_run, resolver);
    assert_eq!(result.unwrap().reply, "Checked.");
    let tool_results: Vec<String> = client
        .requests()
        .last()
        .into_iter()
        .flatten()
        .filter_map(|m| match m {
            ToolMessage::ToolResult { name, content, .. } if name == "inspect_viewport" => {
                Some(content.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert!(tool_results[0].contains("ReferenceError: missingFn is not defined"));
    assert!(tool_results[0].contains("deprecated helper"));
    assert!(!tool_results[1].contains("script_diagnostics"));
}

#[tokio::test]
async fn it_pap_404_finish_verification_repairs_errors_and_caps_at_two_attempts() {
    // CONFORMANCE: REQ-PAP-454 / IT-PAP-404
    // COUNTEREXAMPLE: finish-time verification accepts a throwing <script> without re-prompting, or loops past 2 automatic correction attempts.
    use crate::canvas_inspect::{
        CanvasInspectStore, DiagnosticKind, DiagnosticLevel, ScriptDiagnostic,
    };
    let specs = model_tools::compose_tool_specs(false);
    let plugins = PluginAuthoringSnapshot::default();
    let broken_body = "<p>Calc</p><script>throw new Error('broken calc');</script>";

    // 1. Repairs cleanly after 1 automatic finish-time prompt.
    let store1 = CanvasInspectStore::new();
    let (tx1, mut rx1) = tokio::sync::mpsc::unbounded_channel();
    let client1 = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message("Done first try.".into()),
        ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": "<p>Calc</p><script>window.__ok = true;</script>" }),
        )]),
        ToolChatResponse::Message("Fixed.".into()),
    ]);
    let inspect1 = InspectContext {
        store: &store1,
        screenshot: None,
        document_id: "doc-fix",
        turn_id: "turn-fix",
        auto_verify_scripts: true,
    };
    let run1 = run_tool_loop_with_sources(
        &client1,
        vec![ToolMessage::User("add script".into())],
        &specs,
        "<p>Empty</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": broken_body }),
        )])),
        &tx1,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(inspect1),
        None,
        None,
        false,
        None,
    );
    let resolver1 = async {
        let mut count = 0usize;
        while let Some(ev) = rx1.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let req_id = ev["request_id"].as_str().unwrap();
                count += 1;
                let report = if count == 1 {
                    empty_report_with_diagnostics(vec![ScriptDiagnostic {
                        level: DiagnosticLevel::Error,
                        kind: DiagnosticKind::Exception,
                        message: "Error: broken calc".into(),
                        line: Some(1),
                        column: Some(10),
                        stack: None,
                        count: 1,
                    }])
                } else {
                    empty_report_with_diagnostics(vec![])
                };
                store1.resolve("doc-fix", req_id, Ok(report)).unwrap();
                if count == 2 {
                    break;
                }
            }
        }
    };
    let (res1, _) = tokio::join!(run1, resolver1);
    let res1 = res1.unwrap();
    assert!(!res1.watchdog_stopped);
    assert_eq!(res1.reply, "Fixed.");
    assert!(res1.body.contains("window.__ok = true"));
    let reqs1 = client1.requests();
    assert!(
        reqs1[1].iter().any(|m| matches!(m, ToolMessage::User(text) if text.contains("Error: broken calc") && text.contains("1 correction attempt remains"))),
        "first finish failure must re-prompt with diagnostic summary"
    );

    // 2. Unfixed error across 2 attempts stops with script_runtime watchdog and preserves edits.
    let store2 = CanvasInspectStore::new();
    let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel();
    let client2 = ScriptedClient::with_tools(vec![
        ToolChatResponse::Message("Attempt 0".into()),
        ToolChatResponse::Message("Attempt 1".into()),
        ToolChatResponse::Message("Attempt 2".into()),
    ]);
    let inspect2 = InspectContext {
        store: &store2,
        screenshot: None,
        document_id: "doc-cap",
        turn_id: "turn-cap",
        auto_verify_scripts: true,
    };
    let run2 = run_tool_loop_with_sources(
        &client2,
        vec![ToolMessage::User("add script".into())],
        &specs,
        "<p>Empty</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": broken_body }),
        )])),
        &tx2,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(inspect2),
        None,
        None,
        false,
        None,
    );
    let resolver2 = async {
        let mut count = 0usize;
        while let Some(ev) = rx2.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let req_id = ev["request_id"].as_str().unwrap();
                count += 1;
                store2
                    .resolve(
                        "doc-cap",
                        req_id,
                        Ok(empty_report_with_diagnostics(vec![ScriptDiagnostic {
                            level: DiagnosticLevel::Error,
                            kind: DiagnosticKind::Exception,
                            message: "Error: still broken".into(),
                            line: Some(1),
                            column: Some(10),
                            stack: None,
                            count: 1,
                        }])),
                    )
                    .unwrap();
                if count == 3 {
                    break;
                }
            }
        }
    };
    let (res2, _) = tokio::join!(run2, resolver2);
    drop(tx2);
    let mut events2 = Vec::new();
    while let Ok(ev) = rx2.try_recv() {
        events2.push(ev);
    }
    let res2 = res2.unwrap();
    assert!(res2.watchdog_stopped);
    assert!(res2.body.contains("broken calc"), "edits must be preserved");
    assert!(res2.reply.contains("Error: still broken"));
    assert!(events2.iter().any(|ev| {
        ev["type"] == "loop_watchdog"
            && ev["reason"] == "script_runtime"
            && ev["setting"] == "script_runtime_corrections"
            && ev["limit"] == 2
            && ev["attempts"] == 2
            && ev["changed"] == true
    }));
}

#[tokio::test]
async fn it_pap_404_finish_verification_skips_warnings_unchanged_headless_and_unavailable() {
    // CONFORMANCE: REQ-PAP-454 / IT-PAP-404
    // COUNTEREXAMPLE: warnings alone block turn completion, unchanged scripts trigger finish-time inspection, headless turns block, or an unavailable canvas fails the turn.
    use crate::canvas_inspect::{
        CanvasInspectStore, DiagnosticKind, DiagnosticLevel, InspectError, ScriptDiagnostic,
    };
    let specs = model_tools::compose_tool_specs(false);
    let plugins = PluginAuthoringSnapshot::default();

    // 1. Warn-only diagnostics allow completion without correction.
    let store_warn = CanvasInspectStore::new();
    let (tx_w, mut rx_w) = tokio::sync::mpsc::unbounded_channel();
    let client_w = ScriptedClient::with_tools(vec![ToolChatResponse::Message("Warn ok.".into())]);
    let run_w = run_tool_loop_with_sources(
        &client_w,
        vec![ToolMessage::User("add script".into())],
        &specs,
        "<p>Empty</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": "<p>Ok</p><script>console.warn('heads up');</script>" }),
        )])),
        &tx_w,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(InspectContext {
            store: &store_warn,
            screenshot: None,
            document_id: "doc-w",
            turn_id: "turn-w",
            auto_verify_scripts: true,
        }),
        None,
        None,
        false,
        None,
    );
    let resolver_w = async {
        while let Some(ev) = rx_w.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let req_id = ev["request_id"].as_str().unwrap();
                store_warn
                    .resolve(
                        "doc-w",
                        req_id,
                        Ok(empty_report_with_diagnostics(vec![ScriptDiagnostic {
                            level: DiagnosticLevel::Warn,
                            kind: DiagnosticKind::Console,
                            message: "heads up".into(),
                            line: None,
                            column: None,
                            stack: None,
                            count: 1,
                        }])),
                    )
                    .unwrap();
                break;
            }
        }
    };
    let (res_w, _) = tokio::join!(run_w, resolver_w);
    let res_w = res_w.unwrap();
    assert!(!res_w.watchdog_stopped);
    assert_eq!(res_w.reply, "Warn ok.");

    // 2. Unchanged executable script (only paragraph edited) never emits canvas_inspect_required.
    let store_unchanged = CanvasInspectStore::new();
    let (tx_u, mut rx_u) = tokio::sync::mpsc::unbounded_channel();
    let client_u =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message("Text edited.".into())]);
    let initial_with_script = "<p id=\"p1\">Old</p><script>const x = 1;</script>";
    let res_u = run_tool_loop_with_sources(
        &client_u,
        vec![ToolMessage::User("edit text".into())],
        &specs,
        initial_with_script.into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_element",
            json!({ "id": "p1", "html": "<p>New</p>" }),
        )])),
        &tx_u,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(InspectContext {
            store: &store_unchanged,
            screenshot: None,
            document_id: "doc-u",
            turn_id: "turn-u",
            auto_verify_scripts: true,
        }),
        None,
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(res_u.reply, "Text edited.");
    drop(tx_u);
    while let Ok(ev) = rx_u.try_recv() {
        assert_ne!(ev["type"], "canvas_inspect_required");
    }

    // 3. Headless turn (auto_verify_scripts: false) skips finish-time inspection.
    let store_headless = CanvasInspectStore::new();
    let (tx_h, mut rx_h) = tokio::sync::mpsc::unbounded_channel();
    let client_h =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message("Headless done.".into())]);
    let res_h = run_tool_loop_with_sources(
        &client_h,
        vec![ToolMessage::User("add script".into())],
        &specs,
        "<p>Empty</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": "<p>Hi</p><script>throw 1;</script>" }),
        )])),
        &tx_h,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(InspectContext {
            store: &store_headless,
            screenshot: None,
            document_id: "doc-h",
            turn_id: "turn-h",
            auto_verify_scripts: false,
        }),
        None,
        None,
        false,
        None,
    )
    .await
    .unwrap();
    assert_eq!(res_h.reply, "Headless done.");
    drop(tx_h);
    while let Ok(ev) = rx_h.try_recv() {
        assert_ne!(ev["type"], "canvas_inspect_required");
    }

    // 4. CanvasUnavailable degrades cleanly without blocking completion.
    let store_unavail = CanvasInspectStore::new();
    let (tx_na, mut rx_na) = tokio::sync::mpsc::unbounded_channel();
    let client_na =
        ScriptedClient::with_tools(vec![ToolChatResponse::Message("Unavailable ok.".into())]);
    let run_na = run_tool_loop_with_sources(
        &client_na,
        vec![ToolMessage::User("add script".into())],
        &specs,
        "<p>Empty</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": "<p>Hi</p><script>const ok = 1;</script>" }),
        )])),
        &tx_na,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(InspectContext {
            store: &store_unavail,
            screenshot: None,
            document_id: "doc-na",
            turn_id: "turn-na",
            auto_verify_scripts: true,
        }),
        None,
        None,
        false,
        None,
    );
    let resolver_na = async {
        while let Some(ev) = rx_na.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let req_id = ev["request_id"].as_str().unwrap();
                store_unavail
                    .resolve("doc-na", req_id, Err(InspectError::CanvasUnavailable))
                    .unwrap();
                break;
            }
        }
    };
    let (res_na, _) = tokio::join!(run_na, resolver_na);
    let res_na = res_na.unwrap();
    assert!(!res_na.watchdog_stopped);
    assert_eq!(res_na.reply, "Unavailable ok.");
}

#[tokio::test]
async fn it_pap_404_shielded_diagnostics_and_correction_prompt_are_redacted() {
    // CONFORMANCE: REQ-PAP-454 / IT-PAP-404
    // COUNTEREXAMPLE: sensitive PII logged to console.error or uncaught errors leaks unredacted in inspect_viewport results or finish-time correction prompts to a hosted model.
    use crate::canvas_inspect::{
        CanvasInspectStore, DiagnosticKind, DiagnosticLevel, ScriptDiagnostic,
    };
    let _guard = crate::shield::TEST_LOCK.lock().await;

    struct PiiDetector;
    #[async_trait::async_trait]
    impl crate::shield::Detector for PiiDetector {
        async fn detect(&self, text: &str) -> Result<Vec<crate::shield::redact::Finding>, String> {
            Ok(if text.contains("Anna Berger") {
                vec![crate::shield::redact::Finding {
                    span: "Anna Berger".into(),
                    kind: crate::shield::table::Kind::Person,
                }]
            } else {
                vec![]
            })
        }
    }

    let profile = tempfile::tempdir().unwrap();
    let session = crate::shield::Session::open(
        profile.path(),
        "doc-shielded-diag",
        crate::shield::store::Choice::ReplaceAll,
        std::sync::Arc::new(PiiDetector),
        "anthropic",
    )
    .unwrap();
    let inner = std::sync::Arc::new(ScriptedClient::with_tools(vec![
        ToolChatResponse::Calls(vec![call("inspect_viewport", json!({}))]),
        ToolChatResponse::Message("Attempt 1".into()),
        ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": "<p>Clean</p><script>window.__fixed = true;</script>" }),
        )]),
        ToolChatResponse::Message("Done.".into()),
    ]));
    let shielded = crate::shield::ShieldClient::wrap(inner.clone(), std::sync::Arc::new(session));

    let store = CanvasInspectStore::new();
    let specs = model_tools::compose_tool_specs(false);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let inspect = InspectContext {
        store: &store,
        screenshot: None,
        document_id: "doc-shield",
        turn_id: "turn-shield",
        auto_verify_scripts: true,
    };
    let plugins = PluginAuthoringSnapshot::default();
    let run = run_tool_loop_with_sources(
        shielded.as_ref(),
        vec![ToolMessage::User("add script".into())],
        &specs,
        "<p>Initial</p>".into(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![call(
            "replace_document",
            json!({ "html": "<p>Form</p><script>console.error('Bad for customer');</script>" }),
        )])),
        &tx,
        test_loop_config(),
        false,
        &[],
        &[],
        &plugins,
        None,
        false,
        None,
        Some(inspect),
        None,
        None,
        false,
        None,
    );
    let resolver = async {
        let mut count = 0usize;
        while let Some(ev) = rx.recv().await {
            if ev["type"] == "canvas_inspect_required" {
                let req_id = ev["request_id"].as_str().unwrap();
                count += 1;
                let report = if count <= 2 {
                    empty_report_with_diagnostics(vec![ScriptDiagnostic {
                        level: DiagnosticLevel::Error,
                        kind: DiagnosticKind::Console,
                        message: "Bad for Anna Berger".into(),
                        line: None,
                        column: None,
                        stack: None,
                        count: 1,
                    }])
                } else {
                    empty_report_with_diagnostics(vec![])
                };
                store.resolve("doc-shield", req_id, Ok(report)).unwrap();
                if count == 3 {
                    break;
                }
            }
        }
    };
    let (res, _) = tokio::join!(run, resolver);
    assert_eq!(res.unwrap().reply, "Done.");
    let sent_msgs: Vec<ToolMessage> = inner.requests().into_iter().flatten().collect();
    for msg in &sent_msgs {
        let text = match msg {
            ToolMessage::ToolResult { content, .. } | ToolMessage::User(content) => content,
            _ => continue,
        };
        assert!(
            !text.contains("Anna Berger"),
            "PII inside script_diagnostics and correction prompt must be redacted before reaching hosted model: {text}"
        );
    }
    assert!(sent_msgs.iter().any(|m| matches!(
        m,
        ToolMessage::ToolResult { name, content, .. }
            if name == "inspect_viewport" && content.contains("[Person ")
    )));
    assert!(sent_msgs.iter().any(|m| matches!(
        m,
        ToolMessage::User(content)
            if content.contains("found runtime errors") && content.contains("[Person ")
    )));
}

#[test]
fn ut_pap_354_dynamic_live_context_elision_keeps_prefix_until_near_limit() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-354
    // COUNTEREXAMPLE: max_request_chars: 0 elides early exchanges below live n_ctx,
    // breaking the KV-cache prefix, or fails to elide once approaching live n_ctx.
    use super::tool_loop::{effective_request_char_budget, live_context_target_tokens};

    // For a 131,072-token window, target is max(85% = 111,411, 131,072 - 32,768 = 98,304) = 111,411.
    assert_eq!(live_context_target_tokens(131_072), 111_411);
    // For a 524,288-token window, target is max(85% = 445,644, 524,288 - 32,768 = 491,520) = 491,520.
    assert_eq!(live_context_target_tokens(524_288), 491_520);

    // Under target: budget is 0 (no elision, KV-cache prefix preserved).
    assert_eq!(
        effective_request_char_budget(0, Some(131_072), Some(80_000), 250_000, 240_000),
        0
    );
    // Above target: budget drops below current_messages_chars so elide_oldest_exchanges trims excess.
    let budget = effective_request_char_budget(0, Some(131_072), Some(115_000), 360_000, 345_000);
    assert!(budget > 0 && budget < 360_000, "budget={budget}");
    // Explicit override > 0 wins verbatim.
    assert_eq!(
        effective_request_char_budget(12_345, Some(131_072), Some(1_000), 50_000, 10_000),
        12_345
    );
}

#[tokio::test]
async fn ut_pap_354_context_overflow_retries_once_and_stops_when_irreducible() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-354
    // COUNTEREXAMPLE: ContextOverflow aborts without eliding oldest exchanges, or retries endlessly when irreducible.
    struct OverflowRecoverClient {
        live_ctx: u64,
        step_index: std::sync::atomic::AtomicUsize,
        requests: std::sync::Mutex<Vec<Vec<ToolMessage>>>,
    }
    #[async_trait::async_trait]
    impl LlmClient for OverflowRecoverClient {
        fn name(&self) -> String {
            "llamacpp/ggml-org/gemma-4-31B-it-GGUF".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        fn context_window(&self) -> Option<u64> {
            Some(self.live_ctx)
        }
        async fn chat_stream(&self, _request: ChatRequest) -> Result<TokenStream, LlmError> {
            Ok(Box::pin(futures::stream::empty()))
        }
        async fn chat_tools(
            &self,
            messages: Vec<ToolMessage>,
            _tools: &[ToolSpec],
        ) -> Result<ToolChatStep, LlmError> {
            self.requests.lock().unwrap().push(messages);
            let idx = self
                .step_index
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match idx {
                0 => Ok(ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![
                    ToolCall {
                        id: "read-2".into(),
                        name: "read_element".into(),
                        arguments: json!({"id": "p1"}),
                        meta: None,
                    },
                ]))),
                1 => Err(LlmError::ContextOverflow {
                    prompt_tokens: Some(40_000),
                    context_window: Some(32_768),
                    detail: "overflow".into(),
                }),
                _ => Ok(ToolChatStep::unmeasured(ToolChatResponse::Message(
                    "Recovered.".into(),
                ))),
            }
        }
    }

    let no_skills = PluginAuthoringSnapshot::default();
    let specs = tool_specs();
    let body = format!("<p>{}</p>", "x".repeat(40_000));
    let client = OverflowRecoverClient {
        live_ctx: 32_768,
        step_index: std::sync::atomic::AtomicUsize::new(0),
        requests: std::sync::Mutex::new(Vec::new()),
    };
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let result = run_tool_loop(
        &client,
        vec![ToolMessage::User("check".into())],
        &specs,
        body.clone(),
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "read-1".into(),
            name: "read_element".into(),
            arguments: json!({"id": "p1"}),
            meta: None,
        }])),
        &tx,
        ToolLoopConfig {
            max_identical_calls: 0,
            max_stale_reads: 0,
            max_request_chars: 0,
            ..test_loop_config()
        },
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    .expect("overflow recovered on retry");
    assert_eq!(result.reply, "Recovered.");
    {
        let reqs = client.requests.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert!(reqs[2]
            .iter()
            .any(|m| matches!(m, ToolMessage::Assistant(t) if t == ELISION_NOTE)));
    }

    // Irreducible single exchange: does not retry endlessly, surfaces the ContextOverflow.
    struct IrreducibleOverflowClient {
        calls: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl LlmClient for IrreducibleOverflowClient {
        fn name(&self) -> String {
            "llamacpp/ggml-org/gemma-4-31B-it-GGUF".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(&self, _request: ChatRequest) -> Result<TokenStream, LlmError> {
            Ok(Box::pin(futures::stream::empty()))
        }
        async fn chat_tools(
            &self,
            _messages: Vec<ToolMessage>,
            _tools: &[ToolSpec],
        ) -> Result<ToolChatStep, LlmError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(LlmError::ContextOverflow {
                prompt_tokens: Some(50_000),
                context_window: Some(32_768),
                detail: "too big".into(),
            })
        }
    }
    let irreducible = IrreducibleOverflowClient {
        calls: std::sync::atomic::AtomicUsize::new(0),
    };
    let Err(err) = run_tool_loop(
        &irreducible,
        vec![ToolMessage::User("check".into())],
        &specs,
        body,
        ToolChatStep::unmeasured(ToolChatResponse::Calls(vec![ToolCall {
            id: "only-read".into(),
            name: "read_element".into(),
            arguments: json!({"id": "p1"}),
            meta: None,
        }])),
        &tx,
        ToolLoopConfig {
            max_request_chars: 0,
            ..test_loop_config()
        },
        false,
        &[],
        &[],
        &no_skills,
    )
    .await
    else {
        panic!("expected ContextOverflow");
    };
    assert_eq!(
        irreducible.calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(matches!(err, LlmError::ContextOverflow { .. }));
}

/// UT-PAP-1278 (DET-PAP-491, issue #2431): `create_version` schema, scope
/// gating, progressive discovery, explicit-only prompt rule, and validation.
#[tokio::test]
async fn ut_pap_1278_create_version_schema_gating_and_validation() {
    // CONFORMANCE: REQ-PAP-467 / UT-PAP-1278
    // COUNTEREXAMPLE: `create_version` is exposed to helpers/compose or un-deferred,
    // accepts unknown arguments, allows immutable documents, mints a duplicate version
    // when unchanged with no pending edits, ignores handover `version_floor`, or writes
    // to disk mid-turn.
    let spec = tool_specs()
        .into_iter()
        .find(|s| s.name == "create_version")
        .expect("create_version offered in document tool_specs");
    assert_eq!(spec.parameters["additionalProperties"], json!(false));
    assert_eq!(spec.parameters["required"], json!([]));
    assert!(spec.parameters["properties"]
        .as_object()
        .unwrap()
        .is_empty());
    assert!(spec
        .description
        .contains("ONLY when the author explicitly asks"));
    assert!(!helper_tool_specs()
        .iter()
        .any(|s| s.name == "create_version"));
    assert!(!compose_tool_specs(true)
        .iter()
        .any(|s| s.name == "create_version"));
    assert!(live_document_mutation_effect("create_version"));
    assert!(is_write_tool("create_version"));
    assert!(local_tools::is_deferred(&spec));
    assert_eq!(
        crate::conversation_live::human_tool_label("create_version"),
        "Creating document version"
    );
    assert_eq!(
        crate::conversation_live::human_tool_label("create_library_document_version"),
        "Creating document version"
    );

    let prompt = tool_system_prompt();
    assert!(
        prompt.contains("create_version")
            && prompt.contains(
                "ONLY when the user explicitly asks to create, save, or publish a version"
            ),
        "Rule 10 must guard create_version: {prompt}"
    );

    let all = tool_specs();
    for query in ["version", "publish", "snapshot"] {
        let mut discovered = std::collections::HashSet::new();
        let found: serde_json::Value = serde_json::from_str(&local_tools::discover(
            &call("find_tools", json!({ "query": query })),
            &all,
            &mut discovered,
        ))
        .expect("discover JSON");
        assert!(
            found["loaded_tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["name"] == "create_version"),
            "query {query:?} must discover create_version: {found}"
        );
    }

    let root = tempfile::tempdir().unwrap();
    let registry = crate::identities::IdentityRegistry::start(
        root.path(),
        crate::identities::Transport::Disabled,
    )
    .await
    .unwrap();
    let runtime = registry.current();
    let doc = runtime
        .store
        .create("Versioned Draft", "plain", "")
        .unwrap();
    runtime
        .store
        .update(&doc.id, None, Some("<p>Initial body</p>"), "", None)
        .unwrap();

    // Missing context refuses.
    let mut requested = false;
    let mut unchanged = None;
    let err = run_create_version(
        &call("create_version", json!({})),
        None,
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(err.starts_with("error:"), "{err}");
    assert!(!requested && unchanged.is_none());

    // Extra arguments and non-object arguments refuse.
    let err_extra = run_create_version(
        &call("create_version", json!({ "note": "nope" })),
        Some((&runtime, &doc.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(err_extra.starts_with("error:"), "{err_extra}");
    let err_non_obj = run_create_version(
        &call("create_version", json!("bad")),
        Some((&runtime, &doc.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(err_non_obj.starts_with("error:"), "{err_non_obj}");

    // Unpublished document requests Version 0 and writes zero ledger entries mid-turn.
    let ok_v0 = run_create_version(
        &call("create_version", json!({})),
        Some((&runtime, &doc.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(ok_v0.contains("Version 0"), "{ok_v0}");
    assert!(requested && unchanged.is_none());
    assert!(runtime.ledger.versions_for(&doc.id).unwrap().is_empty());

    // Immutable/received document refuses.
    let signer_dir = tempfile::tempdir().unwrap();
    let signer = crate::ledger::identity::NodeIdentity::load_or_generate(
        &signer_dir.path().join("node.key"),
    )
    .unwrap();
    let canonical = "<!doctype html><html><head><title>Recv</title></head><body data-papyrus-body><p>Immutable</p></body></html>";
    let entry = crate::ledger::Ledger::new(signer_dir.path().join("recv.jsonl"))
        .record(
            &signer,
            "recv-doc",
            canonical.as_bytes(),
            "2026-12-22T10:00:00Z".into(),
        )
        .unwrap();
    let artifact = crate::ledger::proof::embed(canonical, &entry).unwrap();
    let received = runtime
        .store
        .import_received(artifact.as_bytes(), "plain", "")
        .unwrap();
    requested = false;
    unchanged = None;
    let err_imm = run_create_version(
        &call("create_version", json!({})),
        Some((&runtime, &received.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(err_imm.starts_with("error:"), "{err_imm}");
    assert!(!requested && unchanged.is_none());

    // Freeze Version 0 directly and verify clean intact state reports unchanged.
    let standalone = runtime.store.standalone_html(&doc.id).unwrap();
    let canonical_doc = runtime
        .sources
        .canonical_with_references(&doc.id, &standalone)
        .unwrap();
    let v0_entry = runtime
        .ledger
        .record(
            &runtime.identity,
            &doc.id,
            canonical_doc.as_bytes(),
            "2026-12-22T10:01:00Z".into(),
        )
        .unwrap();
    let v0_artifact = crate::ledger::proof::embed(&canonical_doc, &v0_entry).unwrap();
    runtime
        .store
        .write_published(&doc.id, v0_entry.index, &v0_artifact)
        .unwrap();

    requested = false;
    unchanged = None;
    let ok_unchanged = run_create_version(
        &call("create_version", json!({})),
        Some((&runtime, &doc.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(
        ok_unchanged.contains("already matches Version 0"),
        "{ok_unchanged}"
    );
    assert!(!requested);
    assert_eq!(unchanged, Some(0));

    // Pending same-turn edits request Version 1 without writing to ledger mid-turn.
    requested = false;
    unchanged = None;
    let ok_pending = run_create_version(
        &call("create_version", json!({})),
        Some((&runtime, &doc.id)),
        true,
        &mut requested,
        &mut unchanged,
    );
    assert!(ok_pending.contains("Version 1"), "{ok_pending}");
    assert!(
        ok_pending.contains("after this turn's edits"),
        "{ok_pending}"
    );
    assert!(requested && unchanged.is_none());
    assert_eq!(runtime.ledger.versions_for(&doc.id).unwrap().len(), 1);

    // Modified working draft requests Version 1 even when has_pending_edits is false.
    runtime
        .store
        .update(&doc.id, None, Some("<p>Modified body</p>"), "", None)
        .unwrap();
    requested = false;
    unchanged = None;
    let ok_mod = run_create_version(
        &call("create_version", json!({})),
        Some((&runtime, &doc.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(ok_mod.contains("Version 1"), "{ok_mod}");
    assert!(requested && unchanged.is_none());
    assert_eq!(runtime.ledger.versions_for(&doc.id).unwrap().len(), 1);

    // Handover version_floor is respected for the first signed version on a handed-over doc.
    let handed = runtime.store.create("Handed Over", "plain", "").unwrap();
    let mut handed_meta = runtime.store.read_meta(&handed.id).unwrap();
    let prior_dir = tempfile::tempdir().unwrap();
    let prior_author = crate::ledger::identity::NodeIdentity::load_or_generate(
        &prior_dir.path().join("prior.key"),
    )
    .unwrap();
    handed_meta.handovers.push(
        crate::handover::HandoverStatement::sign(
            &prior_author,
            &handed.id,
            &runtime.identity.fingerprint(),
            None,
            crate::handover::LastPublication {
                version: Some(2),
                content_hash: None,
            },
            "2026-12-22T10:02:00Z".into(),
        )
        .unwrap(),
    );
    runtime
        .store
        .write_document(&handed_meta, "<p>Handed draft</p>", "body{}")
        .unwrap();
    requested = false;
    unchanged = None;
    let ok_floor = run_create_version(
        &call("create_version", json!({})),
        Some((&runtime, &handed.id)),
        false,
        &mut requested,
        &mut unchanged,
    );
    assert!(ok_floor.contains("Version 3"), "{ok_floor}");
    assert!(requested && unchanged.is_none());
}
