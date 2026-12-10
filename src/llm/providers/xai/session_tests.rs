use super::*;
use axum::{
    extract::{OriginalUri, State},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use serde_json::Value;
use std::sync::Mutex;

type BeforeReply = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

#[tokio::test]
async fn it_pap_183_two_hour_compact_timeout_preserves_state() {
    // CONFORMANCE: REQ-PAP-274 / IT-PAP-183
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: compaction still times out at thirty seconds, or a
    // timeout changes the journal/retries generation with ambiguous ownership.
    type Data = (Arc<tokio::sync::Notify>, Arc<Mutex<Vec<String>>>);
    async fn silent(
        State((reached, requests)): State<Data>,
        OriginalUri(uri): OriginalUri,
    ) -> String {
        requests.lock().unwrap().push(uri.path().to_string());
        reached.notify_one();
        futures::future::pending().await
    }
    let reached = Arc::new(tokio::sync::Notify::new());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let router = Router::new()
        .route("/v1/responses/compact", post(silent))
        .route("/v1/responses", post(silent))
        .with_state((reached.clone(), requests.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("context.json");
    let client = XaiClient::new(
        format!("http://{address}"),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_context_window(Some(10000))
    .with_chaining(true);
    let history = vec![ToolMessage::User("x".repeat(3700))];
    let bound = client
        .bind_document_context(&path, &history)
        .unwrap()
        .unwrap();
    let before = context::Context::load(&path).unwrap().unwrap();
    let body = json!({"model":"model", "input":before.input});
    let pending = client.compact_request(&body);
    tokio::pin!(pending);
    tokio::select! {
        _ = reached.notified() => {},
        result = &mut pending => panic!("compact must be submitted first: {result:?}"),
    }
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    assert!(
        futures::poll!(pending.as_mut()).is_pending(),
        "old compact deadline must not fire"
    );
    tokio::time::advance(std::time::Duration::from_secs(7168)).await;
    assert!(
        futures::poll!(pending.as_mut()).is_pending(),
        "allow two hours"
    );
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    assert!(pending.await.is_err(), "the deadline remains finite");
    tokio::time::resume();
    assert_eq!(*requests.lock().unwrap(), ["/v1/responses/compact"]);
    assert_eq!(context::Context::load(&path).unwrap().unwrap(), before);
    assert!(bound.context_maintenance_usage().is_empty());
    server.abort();
}

struct Fixture {
    url: String,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    replies: Arc<Mutex<Vec<Value>>>,
    before_reply: BeforeReply,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fixture(replies: Vec<Value>) -> Fixture {
    type Data = (
        Arc<Mutex<Vec<(String, Value)>>>,
        Arc<Mutex<Vec<Value>>>,
        Arc<Mutex<Option<Box<dyn Fn() + Send>>>>,
    );
    async fn respond(
        State((requests, replies, hook)): State<Data>,
        OriginalUri(uri): OriginalUri,
        Json(body): Json<Value>,
    ) -> axum::response::Response {
        requests
            .lock()
            .unwrap()
            .push((uri.path().to_owned(), body.clone()));
        if let Some(hook) = hook.lock().unwrap().take() {
            hook();
        }
        let reply = {
            let mut replies = replies.lock().unwrap();
            if replies.is_empty() {
                json!({"error":"unexpected request"})
            } else {
                replies.remove(0)
            }
        };
        if let Some(status) = reply["_status"].as_u64() {
            return (
                axum::http::StatusCode::from_u16(status as u16).unwrap(),
                Json(reply),
            )
                .into_response();
        }
        if body["stream"] == true {
            if let Some(events) = reply["_events"].as_array() {
                return (
                    [("content-type", "text/event-stream")],
                    events
                        .iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect::<String>(),
                )
                    .into_response();
            }
            let events = format!(
                "data: {}\n\ndata: {}\n\ndata: {}\n\n",
                json!({"type":"response.created","response":{"id":reply["id"]}}),
                json!({"type":"response.output_text.delta","delta":"visible-only"}),
                json!({"type":"response.completed","response":reply})
            );
            ([("content-type", "text/event-stream")], events).into_response()
        } else {
            Json(reply).into_response()
        }
    }
    async fn upload(State((requests, _, _)): State<Data>, body: axum::body::Bytes) -> Json<Value> {
        requests.lock().unwrap().push((
            "/v1/files".into(),
            json!({"multipart":String::from_utf8_lossy(&body)}),
        ));
        Json(json!({"id":"file-owned"}))
    }
    async fn remove(
        State((requests, _, _)): State<Data>,
        OriginalUri(uri): OriginalUri,
    ) -> axum::http::StatusCode {
        requests
            .lock()
            .unwrap()
            .push((uri.path().into(), Value::Null));
        axum::http::StatusCode::NO_CONTENT
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let replies = Arc::new(Mutex::new(replies));
    let before_reply = Arc::new(Mutex::new(None));
    let app = Router::new()
        .route("/v1/responses", post(respond))
        .route("/v1/responses/compact", post(respond))
        .route("/v1/files", post(upload))
        .route("/v1/{kind}/{id}", axum::routing::delete(remove))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state((requests.clone(), replies.clone(), before_reply.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fixture {
        url,
        requests,
        replies,
        before_reply,
        server,
    }
}

fn answer(id: &str, output: Value) -> Value {
    json!({"id":id,"output":output,"usage":{"input_tokens":100,"output_tokens":20,"total_tokens":120,"input_tokens_details":{"cached_tokens":17}}})
}
fn text_answer(id: &str) -> Value {
    answer(
        id,
        json!([{"type":"message","id":"private-message-id","role":"assistant","content":[{"type":"output_text","text":"visible answer","annotations":[]}]}]),
    )
}
fn compact() -> Value {
    json!({"object":"response.compaction","id":"compact-1","output":[{"type":"compaction","id":"compact-1","encrypted_content":"opaque-compacted-secret","extension":{"preserve":91}}],
        "usage":{"input_tokens":3700,"output_tokens":25,"total_tokens":3725,"input_tokens_details":{"cached_tokens":13}}})
}

#[tokio::test]
async fn it_pap_182_http_scope_transition_matrix() {
    // CONFORMANCE: REQ-PAP-273 / IT-PAP-182
    // COUNTEREXAMPLE: a changed account/endpoint receives an old head, a model
    // or history change replays private output, or another scope mutates its owner.
    for change in [
        "endpoint", "account", "model", "history", "document", "identity",
    ] {
        let fixture = fixture(vec![text_answer("owned-head"), text_answer("new-head")]).await;
        let directory = tempfile::tempdir().unwrap();
        let profile = directory.path().join("identity-a");
        let path = profile.join("grok-context/document-a.json");
        let client = XaiClient::new(
            fixture.url.clone(),
            "model-a".into(),
            "synthetic".into(),
            false,
        )
        .with_context_window(Some(1_000_000))
        .with_chaining(true);
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        bound
            .chat_tools_whole(
                vec![ToolMessage::User("EARLY_VISIBLE_DECISION".into())],
                &[],
            )
            .await
            .unwrap();
        let mut history = vec![
            ToolMessage::User("EARLY_VISIBLE_DECISION".into()),
            ToolMessage::Assistant("visible answer".into()),
        ];
        bound.finish_context_history(&history).unwrap();
        drop(bound);
        let before_bytes = crate::library_fs::read(&path).unwrap();
        let before = context::Context::load(&path).unwrap().unwrap();
        let endpoint = if change == "endpoint" {
            format!("{}/different", fixture.url)
        } else {
            fixture.url.clone()
        };
        let account = if change == "account" {
            "another-key"
        } else {
            "synthetic"
        };
        let model = if change == "model" {
            "model-b"
        } else {
            "model-a"
        };
        let changed = XaiClient::new(endpoint, model.into(), account.into(), false)
            .with_context_window(Some(1_000_000))
            .with_chaining(true);
        let target = match change {
            "document" => profile.join("grok-context/document-b.json"),
            "identity" => directory
                .path()
                .join("identity-b/grok-context/document-a.json"),
            _ => path.clone(),
        };
        if change == "history" {
            history[0] = ToolMessage::User("CORRECTED_VISIBLE_DECISION".into());
        }
        let isolated = matches!(change, "document" | "identity");
        let result = changed.bind_document_context(&target, if isolated { &[] } else { &history });
        if matches!(change, "endpoint" | "account") {
            assert!(
                result.is_err(),
                "{change}: remote ownership must block incompatible account/endpoint"
            );
            assert_eq!(crate::library_fs::read(&path).unwrap(), before_bytes);
            assert_eq!(
                fixture.requests.lock().unwrap().len(),
                1,
                "no request with changed authority"
            );
            continue;
        }
        let rebound = result.unwrap().unwrap();
        rebound
            .chat_tools_whole(vec![ToolMessage::User("NEXT_ONLY".into())], &[])
            .await
            .unwrap();
        let requests = fixture.requests.lock().unwrap();
        let request = &requests.last().unwrap().1;
        assert_eq!(request["model"], model);
        assert!(request.get("previous_response_id").is_none());
        assert_ne!(request["prompt_cache_key"], before.affinity);
        let wire = request["input"].to_string();
        assert!(!wire.contains("private-message-id"));
        assert_eq!(wire.matches("NEXT_ONLY").count(), 1);
        if isolated {
            assert!(!wire.contains("EARLY_VISIBLE_DECISION"));
            assert_eq!(crate::library_fs::read(&path).unwrap(), before_bytes);
        } else {
            assert!(wire.contains(if change == "history" {
                "CORRECTED_VISIBLE_DECISION"
            } else {
                "EARLY_VISIBLE_DECISION"
            }));
            assert!(wire.contains("visible answer"));
            let saved = context::Context::load(&target).unwrap().unwrap();
            assert!(saved
                .cleanup
                .iter()
                .any(|entry| entry.responses.contains(&"owned-head".to_owned())));
        }
    }
}

#[tokio::test]
async fn it_pap_184_cancelled_upload_keeps_unknown_ownership() {
    // CONFORMANCE: REQ-PAP-275 / IT-PAP-184
    // COUNTEREXAMPLE: cancellation before an upload/response ID is known lets
    // cleanup succeed, guesses a DELETE target, or loses an acknowledged file.
    for acknowledged_file in [false, true] {
        let reached = Arc::new(tokio::sync::Notify::new());
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let app = Router::new().fallback({
            let reached = reached.clone();
            let requests = requests.clone();
            move |request: axum::extract::Request| {
                let reached = reached.clone();
                let requests = requests.clone();
                async move {
                    let route = request.uri().path().to_owned();
                    let method = request.method().clone();
                    requests.lock().unwrap().push(format!("{method} {route}"));
                    if acknowledged_file && route == "/v1/files" {
                        return Json(json!({"id":"acknowledged-file"})).into_response();
                    }
                    reached.notify_one();
                    std::future::pending::<axum::response::Response>().await
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("journal.json");
        let client = XaiClient::new(endpoint, "model".into(), "synthetic".into(), false)
            .with_context_window(Some(1_000_000))
            .with_chaining(true);
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        let task = tokio::spawn(async move {
            bound
                .chat_tools_whole(
                    vec![ToolMessage::FileResult {
                        call_id: "approved-file".into(),
                        name: "read_source".into(),
                        content: "approved".into(),
                        file: super::super::FileInput {
                            name: "synthetic.txt".into(),
                            mime_type: "text/plain".into(),
                            bytes: Arc::new(b"synthetic only".to_vec()),
                            page_range: None,
                        },
                    }],
                    &[],
                )
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
            .await
            .unwrap();
        let pending = context::Context::load(&path).unwrap().unwrap();
        assert!(pending.in_flight);
        assert_eq!(
            pending.files,
            if acknowledged_file {
                vec!["acknowledged-file"]
            } else {
                vec![]
            }
        );
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let rebound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        let reopened = context::Context::load(&path).unwrap().unwrap();
        assert!(reopened.uncertain);
        assert!(!reopened.in_flight);
        assert!(reopened.head.is_none());
        assert!(rebound.release_saved_context(&path).await.is_err());
        let saved = context::Context::load(&path).unwrap().unwrap();
        assert!(saved.cleanup.iter().any(|entry| entry.uncertain));
        if acknowledged_file {
            assert!(saved
                .cleanup
                .iter()
                .any(|entry| entry.files.contains(&"acknowledged-file".to_owned())));
        }
        assert_eq!(
            *requests.lock().unwrap(),
            if acknowledged_file {
                vec!["POST /v1/files", "POST /v1/responses"]
            } else {
                vec!["POST /v1/files"]
            }
        );
        server.abort();
    }
}

#[tokio::test]
async fn ut_pap_480_file_acknowledgement_retention_and_stateless_drop_are_durable() {
    // CONFORMANCE: REQ-PAP-275 / UT-PAP-480
    // COUNTEREXAMPLE: inference precedes file acknowledgement persistence, a
    // retained answer deletes its attachment, or stateless Stop loses cleanup.
    for retained in [true, false] {
        let fixture = fixture(vec![text_answer("file-answer")]).await;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("files");
        let client = XaiClient::new(
            fixture.url.clone(),
            "model".into(),
            "synthetic".into(),
            false,
        )
        .with_context_window(Some(1000000))
        .with_chaining(retained);
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        let journal = journal::Journal::new(&path);
        *fixture.before_reply.lock().unwrap() = Some(Box::new(move || {
            let state = journal.read().unwrap().unwrap();
            assert_eq!(
                state.files,
                ["file-owned"],
                "file ownership is durable before inference"
            );
            assert_eq!(state.in_flight, retained);
        }));
        let file = super::super::FileInput {
            name: "synthetic.json".into(),
            mime_type: "application/json".into(),
            bytes: Arc::new(b"{\"fixture\":true}".to_vec()),
            page_range: None,
        };
        bound
            .chat_tools_whole(
                vec![ToolMessage::FileResult {
                    call_id: "file-call".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file,
                }],
                &[],
            )
            .await
            .unwrap();
        let requests = fixture.requests.lock().unwrap().clone();
        assert_eq!(requests[0].0, "/v1/files");
        assert!(requests[0].1["multipart"]
            .as_str()
            .unwrap()
            .contains("synthetic.json"));
        assert_eq!(requests[1].0, "/v1/responses");
        assert_eq!(
            requests[1].1["input"][0],
            json!({"type":"function_call_output","call_id":"file-call","output":"approved"})
        );
        assert_eq!(
            requests[1].1["input"][1]["content"][1],
            json!({"type":"input_file","file_id":"file-owned"})
        );
        assert_eq!(
            context::Context::load(&path).unwrap().unwrap().files,
            ["file-owned"]
        );
        if retained {
            bound.finish_document_context().await.unwrap();
            assert_eq!(fixture.requests.lock().unwrap().len(), 2);
            bound.release_saved_context(&path).await.unwrap();
            assert_eq!(
                fixture.requests.lock().unwrap()[2..]
                    .iter()
                    .map(|r| r.0.as_str())
                    .collect::<Vec<_>>(),
                ["/v1/responses/file-answer", "/v1/files/file-owned"]
            );
        } else {
            drop(bound); // same last-client drop as Stop: durable before scheduling cleanup
            let queued = context::Context::load(&path).unwrap().unwrap();
            assert!(!queued.active);
            assert_eq!(queued.cleanup[0].files, ["file-owned"]);
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if context::Context::load(&path)
                        .unwrap()
                        .unwrap()
                        .cleanup
                        .is_empty()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                fixture.requests.lock().unwrap()[2].0,
                "/v1/files/file-owned"
            );
            assert_eq!(fixture.requests.lock().unwrap().len(), 3);
        }
    }
    let fixture = fixture(vec![json!({"_events":[]})]).await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("stateless-no-upload");
    let client = XaiClient::new(
        fixture.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_context_window(Some(10000));
    let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
    assert!(bound
        .chat_tools_stream(
            vec![ToolMessage::User("stopped".into())],
            &[],
            ToolStreamSinks::output_only(&|_| {})
        )
        .await
        .is_err());
    let state = context::Context::load(&path).unwrap().unwrap();
    assert!(!state.in_flight);
    assert!(!state.uncertain);
    assert!(state.cleanup.is_empty());
    client.release_saved_context(&path).await.unwrap();
}

#[tokio::test]
async fn ut_pap_479_attachment_submission_is_provider_authoritative() {
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-479
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: a 620 KiB PDF or inline image is rejected by local bytes/context limits.
    for mime in ["application/pdf", "image/png"] {
        let fixture = fixture(vec![
            answer(
                "response-1",
                json!([{"type":"message","content":[{"type":"output_text","text":"accepted"}]}]),
            ),
            answer(
                "response-2",
                json!([{"type":"message","content":[{"type":"output_text","text":"continued"}]}]),
            ),
        ])
        .await;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("admission");
        let client = XaiClient::new(
            fixture.url.clone(),
            "model".into(),
            "synthetic".into(),
            false,
        )
        .with_context_window(Some(500000))
        .with_chaining(true);
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        let payload = Arc::new(vec![b'x'; 635187]);
        let result = bound
            .chat_tools_whole(
                vec![ToolMessage::FileResult {
                    call_id: "c".into(),
                    name: "upload_file".into(),
                    content: "approved".into(),
                    file: super::super::FileInput {
                        name: "lecture.pdf".into(),
                        mime_type: mime.into(),
                        bytes: payload.clone(),
                        page_range: None,
                    },
                }],
                &[],
            )
            .await
            .unwrap();
        assert!(
            matches!(result.response, ToolChatResponse::Message(ref text) if text == "accepted")
        );
        let requests = fixture.requests.lock().unwrap().clone();
        if mime == "application/pdf" {
            assert_eq!(requests[0].0, "/v1/files");
            assert!(requests[0].1["multipart"]
                .as_str()
                .unwrap()
                .contains(&"x".repeat(payload.len())));
            assert_eq!(
                requests[1].1["input"][1]["content"][1]["file_id"],
                "file-owned"
            );
        } else {
            use base64::Engine;
            let url = requests[0].1["input"][1]["content"][1]["image_url"]
                .as_str()
                .unwrap();
            let original = base64::engine::general_purpose::STANDARD
                .decode(url.split_once(',').unwrap().1)
                .unwrap();
            assert_eq!(original.as_slice(), payload.as_slice());
        }
        assert!(requests
            .iter()
            .all(|(path, _)| path != "/v1/responses/compact"));
        // A retained attachment must not create a hidden gate on its next turn.
        bound
            .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
            .await
            .unwrap();
        assert!(fixture
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|(path, _)| path != "/v1/responses/compact"));
        client.release_saved_context(&path).await.unwrap();
    }
}

#[tokio::test]
async fn ut_pap_480_acknowledgements_cancellation_invalidation_and_expiry_are_fail_closed() {
    // CONFORMANCE: REQ-PAP-275 / UT-PAP-480
    // COUNTEREXAMPLE: an interrupted request loses known ownership, a late
    // response reactivates a switched conversation, or ambiguous output retries.
    let fixture = fixture(vec![]).await;
    let directory = tempfile::tempdir().unwrap();
    let client = XaiClient::new(
        fixture.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_context_window(Some(1_000_000))
    .with_chaining(true);
    for acknowledged in [false, true] {
        let path = directory.path().join(context::affinity_key().unwrap());
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        let events = if acknowledged {
            json!([{"type":"response.created","response":{"id":"known-stopped"}}])
        } else {
            json!([])
        };
        *fixture.replies.lock().unwrap() = vec![json!({"_events":events})];
        let count = fixture.requests.lock().unwrap().len();
        assert!(bound
            .chat_tools_stream(
                vec![ToolMessage::User("stop".into())],
                &[],
                ToolStreamSinks::output_only(&|_| {})
            )
            .await
            .is_err());
        let saved = context::Context::load(&path).unwrap().unwrap();
        assert_eq!(saved.in_flight, !acknowledged);
        assert_eq!(saved.head, None);
        assert_eq!(
            saved.responses,
            if acknowledged {
                vec!["known-stopped".to_owned()]
            } else {
                vec![]
            }
        );
        assert_eq!(
            fixture.requests.lock().unwrap().len(),
            count + 1,
            "no ambiguous retry"
        );
        drop(bound);
        client.bind_document_context(&path, &[]).unwrap();
        let reloaded = context::Context::load(&path).unwrap().unwrap();
        assert_eq!(reloaded.responses, saved.responses);
        assert_eq!(reloaded.uncertain, !acknowledged);
        if !acknowledged {
            assert!(client.release_saved_context(&path).await.is_err());
        }
    }
    for prior_uncertain in [false, true] {
        let path = directory.path().join(context::affinity_key().unwrap());
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        let journal = journal::Journal::new(&path);
        journal
            .update(|state| {
                state.uncertain = prior_uncertain;
                Ok(())
            })
            .unwrap();
        *fixture.before_reply.lock().unwrap() = Some(Box::new(move || {
            assert!(
                journal.read().unwrap().unwrap().in_flight,
                "journal before network acknowledgement"
            );
            journal.invalidate().unwrap();
        }));
        *fixture.replies.lock().unwrap() = vec![text_answer("late-owned")];
        assert!(bound
            .chat_tools_stream(
                vec![ToolMessage::User("late".into())],
                &[],
                ToolStreamSinks::output_only(&|_| panic!("invalidated response reached UI"))
            )
            .await
            .is_err());
        let saved = context::Context::load(&path).unwrap().unwrap();
        assert!(!saved.active);
        assert_eq!(saved.head, None);
        assert!(saved.input.is_empty());
        assert_eq!(saved.cleanup[0].responses, ["late-owned"]);
        assert_eq!(
            saved.cleanup[0].uncertain, prior_uncertain,
            "resolve only this request's unknown ownership"
        );
    }
    let path = directory.path().join("expiry");
    let bound = client
        .bind_document_context(
            &path,
            &[ToolMessage::User("canonical early decision".into())],
        )
        .unwrap()
        .unwrap();
    journal::Journal::new(&path)
        .update(|state| {
            state.head = Some("expired".into());
            state.responses.push("expired".into());
            Ok(())
        })
        .unwrap();
    *fixture.replies.lock().unwrap() = vec![
        json!({"_status":404,"error":{"code":"response_not_found"}}),
        text_answer("fresh"),
    ];
    let count = fixture.requests.lock().unwrap().len();
    bound
        .chat_tools_whole(vec![ToolMessage::User("follow up".into())], &[])
        .await
        .unwrap();
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), count + 2);
    assert_eq!(requests[count].1["previous_response_id"], "expired");
    assert!(requests[count + 1].1.get("previous_response_id").is_none());
    assert_eq!(
        requests[count + 1].1["input"][0]["content"],
        "canonical early decision"
    );
    assert_eq!(
        context::Context::load(&path)
            .unwrap()
            .unwrap()
            .head
            .as_deref(),
        Some("fresh")
    );
    for reply in [
        json!({"_status":503}),
        json!({"_events":[{"type":"response.output_text.delta","delta":"already emitted"},{"type":"error","error":{"code":"response_not_found"}}]}),
    ] {
        let path = directory.path().join(context::affinity_key().unwrap());
        let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
        journal::Journal::new(&path)
            .update(|state| {
                state.head = Some("old".into());
                Ok(())
            })
            .unwrap();
        *fixture.replies.lock().unwrap() = vec![reply];
        let count = fixture.requests.lock().unwrap().len();
        assert!(bound
            .chat_tools_stream(
                vec![ToolMessage::User("next".into())],
                &[],
                ToolStreamSinks::output_only(&|_| {})
            )
            .await
            .is_err());
        assert_eq!(fixture.requests.lock().unwrap().len(), count + 1);
        assert!(context::Context::load(&path).unwrap().unwrap().in_flight);
    }
    let path = directory.path().join("malformed");
    let bound = client.bind_document_context(&path, &[]).unwrap().unwrap();
    *fixture.replies.lock().unwrap() = vec![answer(
        "malformed-owned",
        json!([{"type":"function_call","name":"x","call_id":"c","arguments":"bad"}]),
    )];
    assert!(bound
        .chat_tools_whole(vec![ToolMessage::User("next".into())], &[])
        .await
        .is_err());
    let saved = context::Context::load(&path).unwrap().unwrap();
    assert_eq!(saved.responses, ["malformed-owned"]);
    assert!(!saved.in_flight);
    assert_eq!(saved.head, None);
}

#[tokio::test]
async fn ut_pap_478_bound_replay_is_lossless_private_uncapped_and_scoped() {
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: text-only output loses private metadata, an early turn
    // disappears after entry 50, or a changed account inherits old ownership.
    for streaming in [false, true] {
        let private = json!([
            {"type":"reasoning","id":"reasoning-private","encrypted_content":"opaque-private","extension":[1,2]},
            {"type":"web_search_call","id":"search-private","status":"completed","action":{"query":"private-query"}},
            {"type":"message","id":"message-private","role":"assistant","content":[{"type":"output_text","text":"Visible lead-in","annotations":[{"sentinel":5}]}]},
            {"type":"function_call","id":"function-private","call_id":"call-1","name":"read_document","arguments":"{}","extension":{"sentinel":9}}
        ]);
        let fixture = fixture(vec![
            answer("response-1", private.clone()),
            text_answer("response-2"),
            text_answer("response-3"),
        ])
        .await;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("conversation.json");
        let history: Vec<_> = (0..120)
            .map(|n| {
                if n % 2 == 0 {
                    ToolMessage::User(format!("decision-{n}"))
                } else {
                    ToolMessage::Assistant(format!("reply-{n}"))
                }
            })
            .collect();
        let client = XaiClient::new(
            fixture.url.clone(),
            "model-a".into(),
            "synthetic".into(),
            false,
        )
        .with_context_window(Some(1_000_000));
        let bound = client
            .bind_document_context(&path, &history)
            .unwrap()
            .unwrap();
        let affinity = context::Context::load(&path).unwrap().unwrap().affinity;
        let messages = vec![
            ToolMessage::System("Authoritative current document NEW".into()),
            ToolMessage::User("next".into()),
        ];
        let visible = Mutex::new(String::new());
        let sink = |text: &str| visible.lock().unwrap().push_str(text);
        let first = if streaming {
            bound
                .chat_tools_stream(messages.clone(), &[], ToolStreamSinks::output_only(&sink))
                .await
        } else {
            bound.chat_tools_whole(messages.clone(), &[]).await
        }
        .unwrap();
        let ToolChatResponse::Calls(calls) = first.response else {
            panic!("expected calls")
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call-1");
        assert_eq!(calls[0].meta, None);
        let saved = context::Context::load(&path).unwrap().unwrap();
        assert!(!saved.in_flight);
        assert!(saved.responses.is_empty()); // store:false
        assert_eq!(
            &saved.input[saved.input.len() - 4..],
            private.as_array().unwrap()
        );
        let mut next = messages;
        next.push(ToolMessage::AssistantToolCalls(calls));
        next.push(ToolMessage::ToolResult {
            call_id: "call-1".into(),
            name: "read_document".into(),
            content: "NEW".into(),
        });
        let step = bound.chat_tools_whole(next, &[]).await.unwrap();
        assert!(
            matches!(step.response,ToolChatResponse::Message(ref value) if value=="visible answer")
        );
        let requests = fixture.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].1["input"][0]["content"], "decision-0");
        assert_eq!(requests[0].1["input"][119]["content"], "reply-119");
        assert_eq!(
            requests[0].1["input"][120]["content"],
            "Authoritative current document NEW"
        );
        assert_eq!(requests[0].1["store"], false);
        assert_eq!(
            requests[0].1["include"],
            json!(["reasoning.encrypted_content"])
        );
        assert_eq!(requests[0].1["prompt_cache_key"], affinity);
        for (index, item) in private.as_array().unwrap().iter().enumerate() {
            for (key, value) in item.as_object().unwrap() {
                assert_eq!(
                    &requests[1].1["input"][122 + index][key],
                    value,
                    "item {index} field {key}"
                );
            }
        }
        assert_eq!(requests[1].1["input"][126]["type"], "function_call_output");
        assert_eq!(
            visible.into_inner().unwrap(),
            if streaming { "visible-only" } else { "" }
        );
        let mut canonical = history.clone();
        canonical.push(ToolMessage::User("next".into()));
        canonical.push(ToolMessage::Assistant("visible answer".into()));
        bound.finish_context_history(&canonical).unwrap();
        let restarted = client
            .bind_document_context(&path, &canonical)
            .unwrap()
            .unwrap();
        assert_eq!(
            context::Context::load(&path).unwrap().unwrap().affinity,
            affinity
        );
        restarted
            .chat_tools_whole(vec![ToolMessage::User("follow-up".into())], &[])
            .await
            .unwrap();
        let third = fixture.requests.lock().unwrap()[2].1.clone();
        assert!(third["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "private-message-id"));
        let other = directory.path().join("other.json");
        client.bind_document_context(&other, &[]).unwrap();
        assert_ne!(
            context::Context::load(&other).unwrap().unwrap().affinity,
            affinity
        );
        canonical[0] = ToolMessage::User("changed history".into());
        client.bind_document_context(&path, &canonical).unwrap();
        let rebuilt = context::Context::load(&path).unwrap().unwrap();
        assert_ne!(rebuilt.affinity, affinity);
        assert_eq!(rebuilt.input[0]["content"], "changed history");
        let mut owned = rebuilt.clone();
        owned.responses.push("owned-response".into());
        owned.save(&path).unwrap();
        let wrong = XaiClient::new(
            fixture.url.clone(),
            "model-a".into(),
            "wrong-key".into(),
            false,
        )
        .with_context_window(Some(1_000_000));
        assert!(wrong.bind_document_context(&path, &canonical).is_err());
        assert_eq!(context::Context::load(&path).unwrap().unwrap(), owned);
    }
}

#[tokio::test]
async fn ut_pap_479_native_compaction_is_ordered_bounded_atomic_and_accounted() {
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-479
    // COUNTEREXAMPLE: maintenance sees only the latest suffix, the next input
    // drops opaque fields, or optional maintenance blocks otherwise valid inference.
    let mut grown = text_answer("after-compact");
    grown["usage"]["input_tokens"] = json!(7480);
    grown["usage"]["total_tokens"] = json!(7500);
    let fixture = fixture(vec![
        compact(),
        grown,
        compact(),
        text_answer("after-recompact"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("context.json");
    let client = XaiClient::new(
        fixture.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_context_window(Some(10000))
    .with_chaining(true);
    let history = vec![ToolMessage::User("x".repeat(3700))];
    let bound = client
        .bind_document_context(&path, &history)
        .unwrap()
        .unwrap();
    let mut before = context::Context::load(&path).unwrap().unwrap();
    before.context_tokens = 7500;
    before.context_measured = true;
    before.responses.push("old-head".into());
    before.head = Some("old-head".into());
    before.files.push("attached-file".into());
    before.save(&path).unwrap();
    let first = bound
        .chat_tools_whole(vec![ToolMessage::User("next".into())], &[])
        .await
        .unwrap();
    assert_eq!(first.telemetry.len(), 2);
    assert_eq!(first.telemetry[0].phase, "compaction");
    let usage = &first.telemetry[0].usage.as_ref().unwrap();
    assert_eq!(usage.input, Some(3700));
    assert_eq!(usage.output, Some(25));
    assert_eq!(usage.total, Some(3725));
    assert_eq!(usage.cached, Some(13));
    assert_eq!(
        bound.context_maintenance_usage(),
        vec![Some((*usage).clone())]
    );
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(
        requests
            .iter()
            .map(|row| row.0.as_str())
            .collect::<Vec<_>>(),
        ["/v1/responses/compact", "/v1/responses"]
    );
    assert_eq!(requests[0].1["input"], json!(before.input));
    assert_eq!(requests[1].1["input"][0], compact()["output"][0]);
    assert!(requests[1].1.get("previous_response_id").is_none());
    let saved = context::Context::load(&path).unwrap().unwrap();
    assert_eq!(saved.files, ["attached-file"]);
    assert!(saved.cleanup[0].files.is_empty());
    assert_eq!(saved.cleanup[0].responses, ["old-head"]);
    assert_eq!(saved.head.as_deref(), Some("after-compact"));
    bound
        .chat_tools_whole(
            vec![
                ToolMessage::User("next".into()),
                ToolMessage::User("y".repeat(250)),
            ],
            &[],
        )
        .await
        .unwrap();
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests[2].0, "/v1/responses/compact");
    assert_eq!(requests[2].1["input"][0], compact()["output"][0]);
    assert!(requests[3].1.get("previous_response_id").is_none());
    for variant in [
        json!({}),
        {
            let mut value = compact();
            value.as_object_mut().unwrap().remove("usage");
            value
        },
        {
            let mut value = compact();
            value["usage"]["output_tokens"] = json!(5000);
            value
        },
    ] {
        *fixture.replies.lock().unwrap() = vec![variant.clone(), text_answer("fallback")];
        let path = directory.path().join(context::affinity_key().unwrap());
        let bound = client
            .bind_document_context(&path, &history)
            .unwrap()
            .unwrap();
        let mut before = context::Context::load(&path).unwrap().unwrap();
        before.context_tokens = 7500;
        before.context_measured = true;
        before.save(&path).unwrap();
        let count = fixture.requests.lock().unwrap().len();
        bound
            .chat_tools_whole(vec![ToolMessage::User("next".into())], &[])
            .await
            .unwrap();
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), count + 2);
        if variant.get("output").is_none() {
            assert_eq!(requests[count + 1].1["input"][0], before.input[0]);
        } else {
            assert_eq!(requests[count + 1].1["input"][0], variant["output"][0]);
        }
        drop(requests);
        assert_eq!(bound.context_maintenance_usage().len(), 1);
    }
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-479
    // COUNTEREXAMPLE: a late compact result overwrites an independently edited
    // prefix or resurrects an invalidated epoch, then starts paid inference.
    for invalidated in [false, true] {
        *fixture.replies.lock().unwrap() = vec![compact()];
        let path = directory.path().join(context::affinity_key().unwrap());
        let bound = client
            .bind_document_context(&path, &history)
            .unwrap()
            .unwrap();
        let mut seed = context::Context::load(&path).unwrap().unwrap();
        seed.context_tokens = 7500;
        seed.context_measured = true;
        seed.save(&path).unwrap();
        let winner = Arc::new(Mutex::new(None));
        let recorded = winner.clone();
        let journal = journal::Journal::new(&path);
        *fixture.before_reply.lock().unwrap() = Some(Box::new(move || {
            if invalidated {
                journal.invalidate().unwrap();
            } else {
                journal
                    .update(|state| {
                        state
                            .input
                            .push(json!({"role":"user","content":"concurrent winning prefix"}));
                        Ok(())
                    })
                    .unwrap();
            }
            *recorded.lock().unwrap() = journal.read().unwrap();
        }));
        let count = fixture.requests.lock().unwrap().len();
        assert!(bound
            .chat_tools_whole(vec![ToolMessage::User("next".into())], &[])
            .await
            .is_err());
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), count + 1);
        assert_eq!(requests[count].0, "/v1/responses/compact");
        assert_eq!(
            context::Context::load(&path).unwrap(),
            *winner.lock().unwrap()
        );
        let usage = bound.context_maintenance_usage();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].as_ref().unwrap().input, Some(3700));
        assert_eq!(usage[0].as_ref().unwrap().cached, Some(13));
        assert_eq!(usage[0].as_ref().unwrap().output, Some(25));
        assert_eq!(usage[0].as_ref().unwrap().total, Some(3725));
    }
}
#[tokio::test]
async fn ut_pap_478_neutral_binding_preserves_saved_heads_and_scope() {
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: neutral binding migrates or drops an existing head,
    // changes private fields, leaks it into another document/identity, claims
    // its helper clone is bound, or treats a corrupt journal as empty history.
    use crate::llm::{ConversationScope, HistoryAvailability};
    let directory = tempfile::tempdir().unwrap();
    let other_identity = tempfile::tempdir().unwrap();
    for retained in [false, true] {
        let document_id = format!("document-{retained}");
        let scope = ConversationScope {
            profile_dir: directory.path(),
            document_id: &document_id,
        };
        let client = XaiClient::new(
            "http://127.0.0.1:1".into(),
            "fixture-model".into(),
            "synthetic-key".into(),
            false,
        )
        .with_context_window(Some(500000))
        .with_chaining(retained);
        let mut saved = context::Context::new(context::Scope {
            endpoint: "http://127.0.0.1:1".into(),
            account: cleanup::account_fingerprint("synthetic-key"),
            model: "fixture-model".into(),
        })
        .unwrap();
        saved.head = retained.then(|| "saved-response-659".to_string());
        if retained {
            saved.responses.push("saved-response-659".into());
        }
        saved.epoch = 37;
        saved.input = vec![
            json!({"type":"reasoning","id":"private-old","encrypted_content":"opaque-old","extension":{"sentinel":91}}),
        ];
        saved.context_tokens = 1700;
        saved.instructions_digest = "old-instructions".into();
        let path = directory
            .path()
            .join("grok-context")
            .join(format!("{document_id}.json"));
        saved.save(&path).unwrap();
        // Binding does not add UTF-8 bytes to measured token usage.
        let expected = saved.clone();
        let bytes = serde_json::to_vec(&expected).unwrap();
        let bound = client.bind_conversation(scope, &[]).await.unwrap().unwrap();
        assert_eq!(bound.context.history, HistoryAvailability::Included);
        assert!(bound.context.requires_document_revision);
        assert_eq!(bound.client.retains_document_context(), retained);
        assert!(
            !bound.client.supports_chaining(),
            "bound execution owns its continuation"
        );
        assert!(
            !client.retains_document_context(),
            "unbound helper client is unchanged"
        );
        assert!(client.session.is_none());
        let restored = context::Context::load(&path).unwrap().unwrap();
        let expected_fields = serde_json::to_value(&expected).unwrap();
        let actual_fields = serde_json::to_value(&restored).unwrap();
        for field in [
            "version",
            "scope",
            "affinity",
            "epoch",
            "active",
            "head",
            "responses",
            "files",
            "input",
            "history_count",
            "history_digest",
            "instructions_digest",
            "context_tokens",
            "compacted_tokens",
            "in_flight",
            "uncertain",
            "cleanup",
        ] {
            assert_eq!(
                actual_fields[field], expected_fields[field],
                "saved field {field}"
            );
        }
        assert_eq!(
            crate::library_fs::read(&path).unwrap(),
            bytes,
            "existing binding format is unchanged"
        );
        for other in [
            ConversationScope {
                profile_dir: directory.path(),
                document_id: "other-document",
            },
            ConversationScope {
                profile_dir: other_identity.path(),
                document_id: &document_id,
            },
        ] {
            let independent = client.bind_conversation(other, &[]).await.unwrap().unwrap();
            assert_eq!(independent.context.history, HistoryAvailability::Included);
            assert!(independent.context.requires_document_revision);
            let other_path = other
                .profile_dir
                .join("grok-context")
                .join(format!("{}.json", other.document_id));
            let state = context::Context::load(&other_path).unwrap().unwrap();
            assert_eq!(state.head, None);
            assert!(state.responses.is_empty());
            assert!(state.input.is_empty());
            assert_ne!(state.affinity, saved.affinity);
        }
        assert_eq!(
            crate::library_fs::read(&path).unwrap(),
            bytes,
            "other scopes cannot mutate this journal"
        );
        crate::library_fs::write(&path, b"invalid saved context").unwrap();
        assert!(client.bind_conversation(scope, &[]).await.is_err());
        assert_eq!(
            crate::library_fs::read(&path).unwrap(),
            b"invalid saved context"
        );
    }
}

#[tokio::test]
async fn ut_pap_478_opaque_lease_preserves_document_and_credential_exclusion() {
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: hiding the lease behind a trait permits overlapping
    // turns or credential removal, or prevents another document from running.
    use crate::llm::ConversationScope;
    let directory = tempfile::tempdir().unwrap();
    let scope = ConversationScope {
        profile_dir: directory.path(),
        document_id: "document-a",
    };
    let client = XaiClient::new(
        "http://127.0.0.1:1".into(),
        "fixture".into(),
        "synthetic".into(),
        false,
    );
    let lease = client.acquire_conversation_lease(scope).await.unwrap();
    assert!(cleanup::lifecycle().clone().try_write_owned().is_err());
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(25),
        client.acquire_conversation_lease(scope)
    )
    .await
    .is_err());
    let other = client
        .acquire_conversation_lease(ConversationScope {
            document_id: "document-b",
            ..scope
        })
        .await
        .unwrap();
    drop(other);
    drop(lease);
    let reacquired = client.acquire_conversation_lease(scope).await.unwrap();
    drop(reacquired);
    assert!(cleanup::lifecycle().clone().try_write_owned().is_ok());
    assert_eq!(
        crate::library_fs::read_dir(directory.path())
            .unwrap()
            .count(),
        0,
        "leasing creates no journal"
    );
}

#[tokio::test]
async fn ut_pap_479_provider_size_and_stream_errors_preserve_reason_without_retry() {
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-479
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: actual size rejection is hidden, credentials leak, or the same request is retried.
    for (status, streaming) in [(413, false), (400, false), (400, true)] {
        let reply = if streaming {
            json!({"_events":[{"type":"response.created","response":{"id":"stream-failed"}}, {"type":"response.failed","response":{"id":"stream-failed","error":{"message":"context too large; credential synthetic"}}}]})
        } else {
            json!({"_status":status,"error":{"message":"context too large; credential synthetic"}})
        };
        let fixture = fixture(vec![reply]).await;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("context");
        let owner = XaiClient::new(
            fixture.url.clone(),
            "model".into(),
            "synthetic".into(),
            false,
        )
        .with_context_window(Some(500000))
        .with_chaining(true);
        let bound = owner.bind_document_context(&path, &[]).unwrap().unwrap();
        let messages = vec![crate::llm::attachment_tests::file(
            "application/pdf",
            635187,
        )];
        let sink = |_: &str| {};
        let error = if streaming {
            bound
                .chat_tools_stream(messages, &[], ToolStreamSinks::output_only(&sink))
                .await
                .unwrap_err()
        } else {
            bound.chat_tools_whole(messages, &[]).await.unwrap_err()
        };
        let message = error.to_string();
        assert!(message.contains("context too large"));
        assert!(!message.contains("synthetic"));
        assert!(message.contains("[redacted]"));
        assert_eq!(
            fixture.requests.lock().unwrap().len(),
            2,
            "upload and inference, no blind retry"
        );
        let state = context::Context::load(&path).unwrap().unwrap();
        assert_eq!(state.files, vec!["file-owned"]);
        owner.release_saved_context(&path).await.unwrap();
    }
}

#[tokio::test]
async fn ut_pap_062_grok_partial_upload_rejection_keeps_ownership_and_recovers() {
    use crate::llm::attachment_tests::{endpoint, file};
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: the second upload is hidden, blindly retried, loses first-file ownership, or poisons next send.
    let endpoint = endpoint(
        json!({"_upload_status":413,"_upload_after":1,"id":"response-r",
        "output":[{"type":"message","content":[{"type":"output_text","text":"recovered"}]}]}),
    )
    .await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("context.json");
    let owner = XaiClient::new(
        endpoint.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_context_window(Some(500000))
    .with_chaining(true);
    let client = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    let error = client
        .chat_tools_whole(
            vec![
                file("application/pdf", 635187),
                file("application/pdf", 635187),
            ],
            &[],
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("file too large for provider"));
    assert!(error.to_string().contains("approved-file"));
    assert_eq!(
        endpoint.requests.lock().unwrap().len(),
        2,
        "no inference or retry"
    );
    let saved: Value = serde_json::from_slice(&crate::library_fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["files"], json!(["file-submitted"]));
    assert_eq!(saved["in_flight"], false);
    drop(client);
    let client = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    client
        .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
        .await
        .unwrap();
    owner.release_saved_context(&path).await.unwrap();
}

#[tokio::test]
async fn ut_pap_479_large_inline_journal_survives_reload() {
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-479
    // COUNTEREXAMPLE: successful image submission fails persistence or relaunch at the generic 32 MiB journal ceiling.
    let fixture = fixture(vec![text_answer("r1"), text_answer("r2")]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.json");
    let owner = XaiClient::new(
        fixture.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_context_window(Some(500000))
    .with_chaining(true);
    let client = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    let file = crate::llm::attachment_tests::file("image/png", 25 * 1024 * 1024);
    client.chat_tools_whole(vec![file], &[]).await.unwrap();
    assert!(crate::library_fs::metadata(&path).unwrap().len() > context::MAX_STATE_BYTES as u64);
    drop(client);
    let client = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    client
        .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
        .await
        .unwrap();
    let state = context::Context::load(&path).unwrap().unwrap();
    let url = state
        .input
        .iter()
        .find_map(|item| {
            item["content"]
                .as_array()
                .and_then(|parts| parts.iter().find_map(|part| part["image_url"].as_str()))
        })
        .unwrap();
    use base64::Engine;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(url.split_once(',').unwrap().1)
        .unwrap();
    assert_eq!(decoded.len(), 25 * 1024 * 1024);
    assert!(decoded[8..].iter().all(|b| *b == b'x'));
    owner.release_saved_context(&path).await.unwrap();
}

#[tokio::test]
async fn ut_pap_642_guard_removal_submits_text_with_unknown_or_small_capacity() {
    // CONFORMANCE: REQ-PAP-352 / UT-PAP-642
    // COUNTEREXAMPLE: valid text is locally rejected, compacted from guessed bytes, or output-capped.
    for capacity in [None, Some(1), Some(500_000)] {
        let fixture = fixture(vec![text_answer("accepted")]).await;
        let dir = tempfile::tempdir().unwrap();
        let owner = XaiClient::new(
            fixture.url.clone(),
            "model".into(),
            "synthetic".into(),
            false,
        )
        .with_context_window(capacity)
        .with_chaining(true);
        let bound = owner
            .bind_document_context(&dir.path().join("context"), &[])
            .unwrap()
            .unwrap();
        let text = format!("START{}END", "界".repeat(170_000));
        let result = bound
            .chat_tools_whole(vec![ToolMessage::User(text.clone())], &[])
            .await
            .unwrap();
        assert!(matches!(result.response, ToolChatResponse::Message(_)));
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, "/v1/responses");
        assert!(requests[0].1.get("max_output_tokens").is_none());
        assert!(requests[0].1["input"].to_string().contains(&text));
    }
}

#[tokio::test]
async fn it_pap_265_provider_failure_recovery_and_large_stream_are_authoritative() {
    // CONFORMANCE: REQ-PAP-352 / IT-PAP-265
    // COUNTEREXAMPLE: a valid >32 MiB stream is aborted locally, or an actual rejection is retried/leaks its credential.
    let delta = "x".repeat(33 * 1024);
    let mut events = vec![json!({"type":"response.created","response":{"id":"large-stream"}})];
    for _ in 0..1024 {
        events.push(json!({"type":"response.output_text.delta","delta":delta}));
    }
    events.push(json!({"type":"response.completed","response":text_answer("large-stream")}));
    let fixture = fixture(vec![
        json!({"_status":400,"error":{"message":"context rejected synthetic"}}),
        json!({"_events":events}),
        text_answer("continued"),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("context");
    let owner = XaiClient::new(
        fixture.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_chaining(true);
    let bound = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    let error = bound
        .chat_tools_whole(vec![ToolMessage::User("rejected".into())], &[])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("context rejected"));
    assert!(!error.contains("synthetic"));
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
    assert!(!context::Context::load(&path).unwrap().unwrap().in_flight);
    drop(bound);
    let bound = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    let received = std::sync::atomic::AtomicUsize::new(0);
    let output = |text: &str| {
        received.fetch_add(text.len(), std::sync::atomic::Ordering::SeqCst);
    };
    let reasoning = |_: &str| {};
    bound
        .chat_tools_stream(
            vec![ToolMessage::User("valid".into())],
            &[],
            ToolStreamSinks {
                output: &output,
                reasoning_summary: &reasoning,
                ..ToolStreamSinks::silent()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        received.load(std::sync::atomic::Ordering::SeqCst),
        33 * 1024 * 1024
    );
    let saved = context::Context::load(&path).unwrap().unwrap();
    assert_eq!(saved.head.as_deref(), Some("large-stream"));
    assert_eq!(saved.responses, vec!["large-stream"]);
    drop(bound);
    let rebound = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    rebound
        .chat_tools_whole(vec![ToolMessage::User("continue".into())], &[])
        .await
        .unwrap();
    let requests = fixture.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].1["previous_response_id"], "large-stream");
}

#[tokio::test]
async fn ut_pap_020_xai_session_request_rejects_response_incomplete() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: bound xAI session_request ignores response.incomplete and
    // falls back to generic "stream ended without completion".
    let fixture = fixture(vec![json!({
        "_events": [
            {"type": "response.created", "response": {"id": "resp-inc"}},
            {"type": "response.incomplete", "response": {"id": "resp-inc", "status": "incomplete", "incomplete_details": {"reason": "max_output_tokens"}}}
        ]
    })])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.json");
    let owner = XaiClient::new(
        fixture.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    )
    .with_chaining(true);
    let bound = owner.bind_document_context(&path, &[]).unwrap().unwrap();
    let sink = |_: &str| {};
    let err = bound
        .chat_tools_stream(
            vec![ToolMessage::User("check".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("incomplete") && err.contains("max_output_tokens"),
        "expected incomplete reason, got: {err}"
    );
    owner.release_saved_context(&path).await.unwrap();
}
