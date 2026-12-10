//! Google Gemini provider (DET-PAP-022, REQ-PAP-024): `LlmClient` against the
//! Gemini API (`models/{model}:generateContent`). Cloud — selectable only by
//! explicit configuration (`llm.provider: gemini` + an API key); never a
//! default or fallback (REQ-PAP-NF-003). The API key travels in the
//! `x-goog-api-key` header, never in URLs, and is never logged.

use base64::Engine;
use futures::StreamExt;
use serde_json::json;

use super::{
    ChatRequest, LlmClient, LlmError, ModelActivity, TokenStream, TokenUsage, ToolCall,
    ToolChatResponse, ToolChatStep, ToolMessage, ToolSpec, ToolStreamSinks,
};
use std::sync::Arc;

#[path = "gemini/application.rs"]
pub(crate) mod application;
#[path = "gemini/auto.rs"]
mod auto;
pub(crate) use auto::well_formed_mode;
pub use auto::GeminiAutoClient;
#[path = "gemini/session.rs"]
mod session;

pub struct GeminiClient {
    base_url: String,
    model: String,
    api_key: String,
    web_search: bool,
    thinking_level: Option<String>,
    /// Within-turn provider-held conversation (DET-PAP-021 1e, DD-068 revised).
    chaining: bool,
    context_window: Option<u64>,
    http: reqwest::Client,
    session: Option<Arc<session::Session>>,
    /// DET-PAP-012 (issue #1619): how often a background interaction is polled.
    background_poll: std::time::Duration,
    /// DET-PAP-012 (issue #1619): how long one stream connection is held
    /// before Papyrus resumes on a fresh one.
    stream_window: std::time::Duration,
}

/// DET-PAP-012 (issue #1619): Google's production poll cadence for background work.
const BACKGROUND_POLL: std::time::Duration = std::time::Duration::from_secs(2);
/// DET-PAP-012 (issue #1619): Google fails a background interaction whose
/// stream connection stays open for 300 s (verified live 2026-11-18, twice);
/// followed through connections of at most 240 s, a step ran 22 minutes.
const STREAM_WINDOW: std::time::Duration = std::time::Duration::from_secs(240);
/// Consecutive failed polls tolerated before a background step gives up.
const BACKGROUND_POLL_FAILURES: u32 = 5;

/// DET-PAP-012 (issue #1619): Google ended the request at its fixed per-request
/// cap (`deadline_exceeded`, SSE or HTTP 504). Such a step is repeated once in
/// background mode.
pub(crate) fn is_deadline_error(error: &LlmError) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("deadline_exceeded")
        || message.contains("deadline expired before operation could complete")
}

/// DET-PAP-012 (issue #1619): deletes a stateless background interaction once
/// its result is read; dropped while armed (Stop, a failed poll) it spawns the
/// same DELETE so nothing stays stored at Google.
struct BackgroundCleanup {
    http: reqwest::Client,
    url: String,
    api_key: String,
    armed: bool,
}

impl BackgroundCleanup {
    fn request(&self) -> reqwest::RequestBuilder {
        self.http
            .delete(&self.url)
            .header("x-goog-api-key", &self.api_key)
    }

    async fn delete_now(mut self) {
        self.armed = false;
        let outcome = self.request().send().await;
        if crate::debug_enabled() {
            match outcome {
                Ok(response) => eprintln!(
                    "[papyrus-debug] gemini background delete: {} -> {}",
                    self.url,
                    response.status()
                ),
                Err(error) => {
                    eprintln!("[papyrus-debug] gemini background delete failed: {error}")
                }
            }
        }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for BackgroundCleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let request = self.request();
            runtime.spawn(async move {
                let _ = request.send().await;
            });
        }
    }
}

/// Google's header for a client-chosen server deadline, in whole seconds.
pub(crate) const SERVER_TIMEOUT_HEADER: &str = "x-server-timeout";

pub(crate) fn server_timeout_seconds() -> String {
    super::GENERATION_TIMEOUT.as_secs().to_string()
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_gemini_generation_deadline() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: this adapter bypasses the shared generation deadline.
    let client = GeminiClient::new(String::new(), String::new(), String::new(), false, None);
    crate::llm::generation_deadline_tests::assert_two_hour_stream(client.http).await;
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_gemini_requests_server_deadline() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
    // COUNTEREXAMPLE: a streamed or whole Gemini generation omits
    // `X-Server-Timeout`, so Google ends it with "Deadline expired before
    // operation could complete" long before Papyrus's two hours.
    // (streamed, X-Server-Timeout) per generation request.
    type Seen = Arc<std::sync::Mutex<Vec<(bool, Option<String>)>>>;
    let seen: Seen = Arc::default();
    let record = seen.clone();
    let app = axum::Router::new().route(
        "/v1beta/interactions",
        axum::routing::post(
            move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| {
                let record = record.clone();
                async move {
                    let streamed = body["stream"] == json!(true);
                    let deadline = headers
                        .get("x-server-timeout")
                        .map(|value| value.to_str().unwrap().to_string());
                    record.lock().unwrap().push((streamed, deadline));
                    if streamed {
                        let frames = [
                            json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                            json!({"index":0,"delta":{"text":"ok","type":"text"},"event_type":"step.delta"}),
                            json!({"index":0,"event_type":"step.stop"}),
                            json!({"interaction":{"status":"completed","usage":{}},"event_type":"interaction.completed"}),
                        ];
                        let mut sse = String::new();
                        for frame in frames {
                            sse.push_str(&format!("data: {frame}\n\n"));
                        }
                        sse.push_str("data: [DONE]\n\n");
                        axum::response::Response::builder()
                            .header("content-type", "text/event-stream")
                            .body(axum::body::Body::from(sse))
                            .unwrap()
                    } else {
                        axum::response::IntoResponse::into_response(axum::Json(json!({
                            "status": "completed",
                            "steps": [{"type":"model_output","content":[{"type":"text","text":"ok"}]}]
                        })))
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = GeminiClient::new(
        format!("http://{address}"),
        "gemini-test".into(),
        "key".into(),
        false,
        None,
    );
    let messages = vec![ToolMessage::User("hello".into())];
    client
        .chat_tools(messages.clone(), &[])
        .await
        .expect("whole generation");
    let sink = |_: &str| {};
    client
        .chat_tools_stream(messages, &[], ToolStreamSinks::output_only(&sink))
        .await
        .expect("streamed generation");
    server.abort();
    assert_eq!(server_timeout_seconds(), "7200");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (false, Some("7200".to_string())),
            (true, Some("7200".to_string()))
        ]
    );
}

/// Mock Interactions API for the background-mode tests (issue #1619): a
/// streamed POST ends with Google's deadline, a background POST answers
/// `in_progress`, the first poll is still working and the second carries
/// `final_poll`; every request is recorded as (method, body or id).
#[cfg(test)]
struct BackgroundMock {
    seen: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>,
    address: std::net::SocketAddr,
    server: tokio::task::JoinHandle<()>,
}

#[cfg(test)]
impl BackgroundMock {
    async fn start(final_poll: serde_json::Value) -> Self {
        use axum::extract::{Path, State};
        type Shared = (
            Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>,
            serde_json::Value,
        );
        async fn post(
            State((seen, _)): State<Shared>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            seen.lock().unwrap().push(("POST".into(), body.clone()));
            if body["stream"] == json!(true) {
                let frame = json!({"event_type":"error","error":{"message":"Deadline expired before operation could complete.","code":"deadline_exceeded"}});
                return axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(format!("data: {frame}\n\n")))
                    .unwrap();
            }
            axum::response::IntoResponse::into_response(axum::Json(
                json!({"id":"bg-1","status":"in_progress"}),
            ))
        }
        async fn get(
            State((seen, final_poll)): State<Shared>,
            Path(id): Path<String>,
        ) -> axum::Json<serde_json::Value> {
            let polls = {
                let mut seen = seen.lock().unwrap();
                seen.push(("GET".into(), json!(id)));
                seen.iter().filter(|(method, _)| method == "GET").count()
            };
            axum::Json(if polls < 2 {
                json!({"id":"bg-1","status":"in_progress"})
            } else {
                final_poll
            })
        }
        async fn delete(
            State((seen, _)): State<Shared>,
            Path(id): Path<String>,
        ) -> axum::http::StatusCode {
            seen.lock().unwrap().push(("DELETE".into(), json!(id)));
            axum::http::StatusCode::OK
        }
        let seen: Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        let app = axum::Router::new()
            .route("/v1beta/interactions", axum::routing::post(post))
            .route(
                "/v1beta/interactions/{id}",
                axum::routing::get(get).delete(delete),
            )
            .with_state((seen.clone(), final_poll));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        BackgroundMock {
            seen,
            address,
            server,
        }
    }

    fn client(&self) -> GeminiClient {
        GeminiClient::new(
            format!("http://{}", self.address),
            "gemini-test".into(),
            "key".into(),
            false,
            None,
        )
        .with_background_poll(std::time::Duration::from_millis(10))
    }

    fn methods(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    }

    fn posts(&self) -> Vec<serde_json::Value> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, _)| method == "POST")
            .map(|(_, body)| body.clone())
            .collect()
    }
}

/// The final poll echoes the request's single `user_input` before the new
/// steps, as Google does.
#[cfg(test)]
fn background_done() -> serde_json::Value {
    json!({"id":"bg-1","status":"completed","steps":[
        {"type":"user_input","content":[{"type":"text","text":"echo"}]},
        {"type":"model_output","content":[{"type":"text","text":"done"}]}
    ]})
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_gemini_whole_generation_runs_in_background() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
    // COUNTEREXAMPLE: a helper's single request still runs into Google's
    // 600 s cap, or its background interaction stays stored at Google.
    let mock = BackgroundMock::start(background_done()).await;
    let step = mock
        .client()
        .chat_tools(vec![ToolMessage::User("research".into())], &[])
        .await
        .expect("background generation");
    assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "done"));
    assert_eq!(mock.methods(), ["POST", "GET", "GET", "DELETE"]);
    let body = &mock.posts()[0];
    assert_eq!(body["background"], true);
    assert_eq!(body["store"], true);
    assert!(body.get("stream").is_none());
    mock.server.abort();

    // Only the new steps are output and replayed, never the echoed input.
    let mock = BackgroundMock::start(json!({"id":"bg-1","status":"requires_action","steps":[
        {"type":"user_input","content":[{"type":"text","text":"echo"}]},
        {"type":"function_call","id":"c1","name":"record","arguments":{}}
    ]}))
    .await;
    let step = mock
        .client()
        .chat_tools(vec![ToolMessage::User("research".into())], &[])
        .await
        .expect("background tool call");
    let ToolChatResponse::Calls(calls) = step.response else {
        panic!("expected a tool call");
    };
    assert_eq!(
        calls[0].meta,
        Some(json!({"steps":[{"type":"function_call","id":"c1","name":"record","arguments":{}}]}))
    );
    mock.server.abort();
}

/// Streamed-resume mock (issue #1619): the POST stream is cut by Google's
/// deadline after `first`; every `GET …?stream=true` answers with `resumed`
/// and records its `last_event_id`; DELETE is recorded.
#[cfg(test)]
async fn resume_mock(
    first: Vec<serde_json::Value>,
    resumed: Vec<serde_json::Value>,
    hold_first: bool,
) -> (
    Arc<std::sync::Mutex<Vec<String>>>,
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
) {
    use axum::extract::{Path, Query, State};
    type Shared = (
        Arc<std::sync::Mutex<Vec<String>>>,
        Arc<Vec<serde_json::Value>>,
        Arc<Vec<serde_json::Value>>,
        bool,
    );
    fn sse(frames: &[serde_json::Value]) -> axum::response::Response {
        let body: String = frames
            .iter()
            .map(|frame| format!("data: {frame}\n\n"))
            .collect();
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(body))
            .unwrap()
    }
    async fn post(
        State((seen, first, _, hold)): State<Shared>,
        axum::Json(body): axum::Json<serde_json::Value>,
    ) -> axum::response::Response {
        seen.lock().unwrap().push(format!(
            "POST background={} store={} stream={}",
            body["background"], body["store"], body["stream"]
        ));
        if !hold {
            return sse(&first);
        }
        // The connection stays open, as a quietly thinking model's does.
        let frames: Vec<Result<String, std::io::Error>> = first
            .iter()
            .map(|frame| Ok(format!("data: {frame}\n\n")))
            .collect();
        let body = futures::stream::iter(frames).chain(futures::stream::pending());
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from_stream(body))
            .unwrap()
    }
    async fn get(
        State((seen, _, resumed, _)): State<Shared>,
        Path(id): Path<String>,
        Query(query): Query<std::collections::HashMap<String, String>>,
    ) -> axum::response::Response {
        seen.lock().unwrap().push(format!(
            "GET {id} stream={} after={}",
            query.get("stream").map(String::as_str).unwrap_or("-"),
            query
                .get("last_event_id")
                .map(String::as_str)
                .unwrap_or("-")
        ));
        sse(&resumed)
    }
    async fn delete(
        State((seen, _, _, _)): State<Shared>,
        Path(id): Path<String>,
    ) -> axum::http::StatusCode {
        seen.lock().unwrap().push(format!("DELETE {id}"));
        axum::http::StatusCode::OK
    }
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let app = axum::Router::new()
        .route("/v1beta/interactions", axum::routing::post(post))
        .route(
            "/v1beta/interactions/{id}",
            axum::routing::get(get).delete(delete),
        )
        .with_state((seen.clone(), Arc::new(first), Arc::new(resumed), hold_first));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (seen, address, server)
}

#[cfg(test)]
fn deadline_frame() -> serde_json::Value {
    json!({"event_type":"error","error":{"message":"Deadline expired before operation could complete.","code":"deadline_exceeded"}})
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_gemini_stream_resumes_after_google_ends_it() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
    // CONFORMANCE: REQ-PAP-047 / UT-PAP-020 (issue #1619)
    // COUNTEREXAMPLE: a main step ends at Google's cap instead of resuming,
    // resumed text is shown twice, the interaction stays stored at Google, or
    // a long step reports no activity.
    let first = vec![
        json!({"event_id":"e0","interaction":{"id":"bg-1","status":"in_progress"},"event_type":"interaction.created"}),
        json!({"event_id":"e1","index":0,"step":{"type":"thought"},"event_type":"step.start"}),
        json!({"event_id":"e2","index":0,"event_type":"step.stop"}),
        json!({"event_id":"e3","index":1,"step":{"type":"google_search_call","id":"s1"},"event_type":"step.start"}),
        json!({"event_id":"e4","index":1,"delta":{"type":"google_search_call","arguments":{"queries":["hubmap organ models","other"]}},"event_type":"step.delta"}),
        json!({"event_id":"e5","index":1,"event_type":"step.stop"}),
        json!({"event_id":"e6","index":2,"step":{"type":"model_output"},"event_type":"step.start"}),
        json!({"event_id":"e7","index":2,"delta":{"text":"Hel","type":"text"},"event_type":"step.delta"}),
        deadline_frame(),
    ];
    let resumed = vec![
        json!({"event_id":"e8","index":2,"delta":{"text":"lo","type":"text"},"event_type":"step.delta"}),
        json!({"event_id":"e9","index":2,"event_type":"step.stop"}),
        json!({"event_id":"e10","interaction":{"id":"bg-1","status":"completed","usage":{}},"event_type":"interaction.completed"}),
    ];
    let (seen, address, server) = resume_mock(first, resumed, false).await;
    let client = GeminiClient::new(
        format!("http://{address}"),
        "gemini-test".into(),
        "key".into(),
        false,
        None,
    )
    .with_background_poll(std::time::Duration::from_millis(10));
    let shown = std::sync::Mutex::new(String::new());
    let activities = std::sync::Mutex::new(Vec::new());
    let on_text = |text: &str| shown.lock().unwrap().push_str(text);
    let on_activity = |activity: ModelActivity| activities.lock().unwrap().push(activity);
    let step = client
        .chat_tools_stream(
            vec![ToolMessage::User("write".into())],
            &[],
            ToolStreamSinks {
                output: &on_text,
                activity: &on_activity,
                ..ToolStreamSinks::silent()
            },
        )
        .await
        .expect("resumed step");
    server.abort();
    assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "Hello"));
    assert_eq!(*shown.lock().unwrap(), "Hello", "every delta exactly once");
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "POST background=true store=true stream=true",
            "GET bg-1 stream=true after=e7",
            "DELETE bg-1",
        ]
    );
    assert_eq!(
        *activities.lock().unwrap(),
        [
            ModelActivity::Thinking,
            ModelActivity::Searching(None),
            ModelActivity::Searching(Some("hubmap organ models".into())),
            ModelActivity::Writing,
            ModelActivity::Reconnecting,
            ModelActivity::Writing,
        ]
    );
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_gemini_resume_without_progress_gives_up() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
    // COUNTEREXAMPLE: resuming a step that makes no progress never ends, or
    // the abandoned interaction stays stored at Google.
    let first = vec![
        json!({"event_id":"e0","interaction":{"id":"bg-1","status":"in_progress"},"event_type":"interaction.created"}),
        deadline_frame(),
    ];
    let (seen, address, server) = resume_mock(first, vec![deadline_frame()], false).await;
    let client = GeminiClient::new(
        format!("http://{address}"),
        "gemini-test".into(),
        "key".into(),
        false,
        None,
    )
    .with_background_poll(std::time::Duration::from_millis(10));
    let error = client
        .chat_tools_stream(
            vec![ToolMessage::User("write".into())],
            &[],
            ToolStreamSinks::silent(),
        )
        .await
        .expect_err("no progress ends the step");
    assert!(is_deadline_error(&error), "{error}");
    for _ in 0..200 {
        if seen
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.starts_with("DELETE"))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    server.abort();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.iter().filter(|line| line.starts_with("GET")).count(),
        5
    );
    assert!(seen
        .iter()
        .all(|line| !line.starts_with("GET") || line.ends_with("after=e0")));
    assert_eq!(seen.last().map(String::as_str), Some("DELETE bg-1"));
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_020_gemini_stream_moves_to_a_fresh_connection_before_google_fails_it() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020 (issue #1619)
    // COUNTEREXAMPLE: a quiet step holds one connection past Google's 300 s
    // failure point, a planned move shows "Reconnecting", or text is lost or
    // shown twice across the move.
    let first = vec![
        json!({"event_id":"e0","interaction":{"id":"bg-1","status":"in_progress"},"event_type":"interaction.created"}),
        json!({"event_id":"e1","index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
        json!({"event_id":"e2","index":0,"delta":{"text":"Hel","type":"text"},"event_type":"step.delta"}),
    ];
    let resumed = vec![
        json!({"event_id":"e3","index":0,"delta":{"text":"lo","type":"text"},"event_type":"step.delta"}),
        json!({"event_id":"e4","index":0,"event_type":"step.stop"}),
        json!({"event_id":"e5","interaction":{"id":"bg-1","status":"completed","usage":{}},"event_type":"interaction.completed"}),
    ];
    let (seen, address, server) = resume_mock(first, resumed, true).await;
    let client = GeminiClient::new(
        format!("http://{address}"),
        "gemini-test".into(),
        "key".into(),
        false,
        None,
    )
    .with_background_poll(std::time::Duration::from_millis(10))
    .with_stream_window(std::time::Duration::from_millis(200));
    assert_eq!(STREAM_WINDOW, std::time::Duration::from_secs(240));
    let shown = std::sync::Mutex::new(String::new());
    let activities = std::sync::Mutex::new(Vec::new());
    let on_text = |text: &str| shown.lock().unwrap().push_str(text);
    let on_activity = |activity: ModelActivity| activities.lock().unwrap().push(activity);
    let step = client
        .chat_tools_stream(
            vec![ToolMessage::User("write".into())],
            &[],
            ToolStreamSinks {
                output: &on_text,
                activity: &on_activity,
                ..ToolStreamSinks::silent()
            },
        )
        .await
        .expect("step continued on a fresh connection");
    server.abort();
    assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "Hello"));
    assert_eq!(*shown.lock().unwrap(), "Hello");
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "POST background=true store=true stream=true",
            "GET bg-1 stream=true after=e2",
            "DELETE bg-1",
        ]
    );
    assert_eq!(
        *activities.lock().unwrap(),
        [ModelActivity::Thinking, ModelActivity::Writing],
        "a planned move is not reported as reconnecting"
    );
}

impl GeminiClient {
    /// `base_url`/`model`/`api_key`/`web_search`/`thinking_level` come from the
    /// resolved `Config` (DET-PAP-021); this module never reads the environment.
    pub fn new(
        base_url: String,
        model: String,
        api_key: String,
        web_search: bool,
        thinking_level: Option<String>,
    ) -> Self {
        GeminiClient {
            base_url,
            model,
            api_key,
            web_search,
            thinking_level,
            chaining: false,
            context_window: None,
            http: super::generation_http_client(),
            session: None,
            background_poll: BACKGROUND_POLL,
            stream_window: STREAM_WINDOW,
        }
    }

    #[cfg(test)]
    fn with_background_poll(mut self, poll: std::time::Duration) -> Self {
        self.background_poll = poll;
        self
    }

    #[cfg(test)]
    fn with_stream_window(mut self, window: std::time::Duration) -> Self {
        self.stream_window = window;
        self
    }

    pub fn with_chaining(mut self, chaining: bool) -> Self {
        self.chaining = chaining;
        self
    }

    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }

    fn clone_client(&self) -> Self {
        Self {
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: self.api_key.clone(),
            web_search: self.web_search,
            thinking_level: self.thinking_level.clone(),
            chaining: self.chaining,
            context_window: self.context_window,
            http: self.http.clone(),
            session: self.session.clone(),
            background_poll: self.background_poll,
            stream_window: self.stream_window,
        }
    }

    /// REQ-PAP-025 (issue #1361): this client without the provider's search.
    pub(crate) fn search_off(&self) -> Self {
        let mut next = self.clone_client();
        next.web_search = false;
        next
    }

    pub(crate) fn clone_with_thinking(&self, level: Option<String>) -> Self {
        let mut next = self.clone_client();
        next.thinking_level = level;
        next
    }

    #[cfg(test)]
    pub(crate) fn thinking_level(&self) -> Option<&str> {
        self.thinking_level.as_deref()
    }

    fn endpoint(&self) -> String {
        format!(
            "{}/v1beta/interactions",
            self.base_url.trim_end_matches('/')
        )
    }

    /// REQ-PAP-021 / DET-PAP-012 (issue #1619): every generation request asks
    /// Google for the same server deadline as Papyrus's own generation limit.
    /// Without it Google ends long generations with `504 DEADLINE_EXCEEDED`
    /// ("Deadline expired before operation could complete").
    pub(crate) fn generation_request(&self) -> reqwest::RequestBuilder {
        self.http
            .post(self.endpoint())
            .header("x-goog-api-key", &self.api_key)
            .header(SERVER_TIMEOUT_HEADER, server_timeout_seconds())
    }

    fn interaction_url(&self, id: &str) -> String {
        format!("{}/{id}", self.endpoint())
    }

    /// REQ-PAP-021 / DET-PAP-012 (issue #1619): one step as a background
    /// interaction, polled until Google finishes it, so a step may run the
    /// whole generation allowance instead of Google's 600-second cap. The
    /// retained-session guard is resolved exactly as for a streamed step; a
    /// stateless request's interaction is deleted once read (or abandoned),
    /// a chained one is returned for the chain to own.
    async fn background_step(
        &self,
        mut body: serde_json::Value,
        session_request: Option<(Arc<session::Session>, usize)>,
    ) -> Result<(ToolChatStep, Option<String>), LlmError> {
        let stateless = body["store"].as_bool() != Some(true);
        if let Some(fields) = body.as_object_mut() {
            fields.remove("stream");
        }
        body["background"] = json!(true);
        body["store"] = json!(true);
        let started = tokio::time::Instant::now();
        let mut request_guard = match session_request.as_ref() {
            Some((session, _)) => Some(session.begin()?),
            None => None,
        };
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] gemini interaction: POST {} model={} background",
                self.endpoint(),
                self.model
            );
        }
        let response = self
            .generation_request()
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach the Gemini API: {e}"
                )))
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|e| {
            LlmError::transient(LlmError::Protocol(format!(
                "cannot read Gemini response: {e}"
            )))
        })?;
        if crate::debug_enabled() {
            eprintln!("[papyrus-debug] gemini interaction: status={status} raw response = {text}");
        }
        if !status.is_success() {
            if status.is_server_error() {
                drop(request_guard.take());
            } else if let Some(guard) = request_guard.take() {
                guard.known_absent()?;
            }
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!(
                    "Gemini returned {status}: {}",
                    error_message(&text)
                )),
            ));
        }
        let mut value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| LlmError::Protocol(format!("invalid Gemini response JSON: {e}")))?;
        let id = value["id"].as_str().map(str::to_string);
        if let (Some(guard), Some(id)) = (request_guard.as_mut(), id.as_deref()) {
            guard.acknowledge(id)?;
        }
        let cleanup = match (&id, session_request.is_none()) {
            (Some(id), true) => Some(BackgroundCleanup {
                http: self.http.clone(),
                url: self.interaction_url(id),
                api_key: self.api_key.clone(),
                armed: true,
            }),
            _ => None,
        };
        let mut failed_polls = 0;
        while value["status"].as_str() == Some("in_progress") {
            let Some(id) = id.as_deref() else {
                return Err(LlmError::Protocol(
                    "Gemini background interaction has no id".into(),
                ));
            };
            if started.elapsed() >= super::GENERATION_TIMEOUT {
                return Err(LlmError::Unavailable(
                    "Gemini did not finish within the generation deadline".into(),
                ));
            }
            tokio::time::sleep(self.background_poll).await;
            match self.poll_interaction(id).await {
                Ok(next) => {
                    failed_polls = 0;
                    value = next;
                }
                Err(error) => {
                    failed_polls += 1;
                    if failed_polls >= BACKGROUND_POLL_FAILURES {
                        return Err(error);
                    }
                }
            }
        }
        strip_input_echo(&mut value, &body["input"]);
        normalize_interaction_steps(&mut value);
        let usage = parse_usage(&value);
        let response = match parse_interaction_response(&value) {
            Ok(response) => response,
            Err(error) => {
                if let (Some(guard), Some(id)) = (request_guard.take(), id.clone()) {
                    guard.known_unusable(id)?;
                }
                return Err(if protocol_invalid_message(&error.to_string()) {
                    LlmError::transient(error)
                } else {
                    error
                });
            }
        };
        if let Some(guard) = request_guard.take() {
            let id = id.clone().ok_or_else(|| {
                LlmError::Protocol(
                    "Gemini stored no interaction id for a retained conversation".into(),
                )
            })?;
            let covered = session_request
                .as_ref()
                .map(|(_, covered)| *covered)
                .unwrap_or_default();
            match &response {
                ToolChatResponse::Calls(calls) => guard.pending_tools(id, covered, calls)?,
                ToolChatResponse::Message(_) => guard.completed(id, covered)?,
            }
        }
        if let Some(cleanup) = cleanup {
            if stateless {
                cleanup.delete_now().await;
            } else {
                cleanup.disarm();
            }
        }
        let stored = if stateless { None } else { id };
        Ok((ToolChatStep::new(response, usage), stored))
    }

    /// One poll of a background interaction (`GET …/interactions/{id}`).
    async fn poll_interaction(&self, id: &str) -> Result<serde_json::Value, LlmError> {
        let response = self
            .http
            .get(self.interaction_url(id))
            .header("x-goog-api-key", &self.api_key)
            .send()
            .await
            .map_err(|e| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach the Gemini API: {e}"
                )))
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|e| {
            LlmError::transient(LlmError::Protocol(format!(
                "cannot read Gemini response: {e}"
            )))
        })?;
        if !status.is_success() {
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!(
                    "Gemini returned {status}: {}",
                    error_message(&text)
                )),
            ));
        }
        if crate::debug_enabled()
            && serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v["status"].as_str().map(|s| s != "in_progress"))
                .unwrap_or(true)
        {
            eprintln!(
                "[papyrus-debug] gemini background poll: status={status} raw response = {text}"
            );
        }
        serde_json::from_str(&text)
            .map_err(|e| LlmError::Protocol(format!("invalid Gemini response JSON: {e}")))
    }
}

/// DET-PAP-012 (issue #1619): a polled background interaction lists the
/// request's own input steps before the new ones (verified live 2026-11-18);
/// a direct answer does not. Only the new steps are the step's output, and
/// only they may be replayed.
fn strip_input_echo(value: &mut serde_json::Value, input: &serde_json::Value) {
    let input_types: Vec<&str> = match input {
        serde_json::Value::Array(steps) => steps
            .iter()
            .map(|step| step["type"].as_str().unwrap_or_default())
            .collect(),
        serde_json::Value::String(_) => vec!["user_input"],
        _ => return,
    };
    let Some(steps) = value["steps"].as_array_mut() else {
        return;
    };
    let echoed = !input_types.is_empty()
        && steps.len() >= input_types.len()
        && steps
            .iter()
            .zip(&input_types)
            .all(|(step, kind)| step["type"].as_str() == Some(kind));
    if echoed {
        steps.drain(..input_types.len());
    }
}

/// Google's JSON error object's message, or the raw body.
fn error_message(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| text.to_string())
}

/// The Interactions content-part type for an inline file, by MIME family
/// (DET-PAP-022 2, verified live: `document` covers application/pdf and the
/// text formats; `image`/`audio`/`video` cover their families).
fn media_part_type(mime_type: &str) -> &'static str {
    if mime_type.starts_with("image/") {
        "image"
    } else if mime_type.starts_with("audio/") {
        "audio"
    } else if mime_type.starts_with("video/") {
        "video"
    } else {
        "document"
    }
}

fn file_media_step(file: &super::FileInput) -> serde_json::Value {
    let data = base64::engine::general_purpose::STANDARD.encode(file.bytes.as_ref());
    json!({
        "type": "user_input",
        "content": [{
            "type": media_part_type(&file.mime_type),
            "mime_type": file.mime_type,
            "data": data
        }]
    })
}

fn is_result_message(message: &ToolMessage) -> bool {
    matches!(
        message,
        ToolMessage::ToolResult { .. } | ToolMessage::FileResult { .. }
    )
}

/// Map provider-neutral messages to the Interactions API's stateless step
/// contract (DET-PAP-022): returns `(system_instruction, input steps)`.
pub(crate) fn build_input(messages: &[ToolMessage]) -> (Option<String>, Vec<serde_json::Value>) {
    let mut system: Vec<String> = Vec::new();
    let mut steps: Vec<serde_json::Value> = Vec::new();
    let mut pending_media: Vec<serde_json::Value> = Vec::new();
    let flush_media = |steps: &mut Vec<serde_json::Value>,
                       pending_media: &mut Vec<serde_json::Value>| {
        steps.append(pending_media);
    };
    for m in messages {
        if !is_result_message(m) {
            flush_media(&mut steps, &mut pending_media);
        }
        match m {
            ToolMessage::System(s) => system.push(s.clone()),
            ToolMessage::User(u) => steps.push(json!({
                "type": "user_input",
                "content": [{ "type": "text", "text": u }]
            })),
            ToolMessage::Assistant(a) => steps.push(json!({
                "type": "model_output",
                "content": [{ "type": "text", "text": a }]
            })),
            ToolMessage::AssistantToolCalls(calls) => {
                // Replay the model's own signed steps when we have
                // them — the API rejects a replayed function_call step whose
                // signature is missing with 400, and stateless mode requires
                // thought/built-in-tool steps back exactly as received. The
                // first call's meta carries the whole turn's raw steps. Only an
                // absent Google Search mode is supplied at this boundary.
                match calls.first().and_then(|c| c.meta.as_ref()) {
                    Some(meta) if meta["steps"].is_array() => {
                        steps.extend(
                            meta["steps"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .cloned()
                                .map(normalize_replay_step),
                        );
                    }
                    _ => {
                        for c in calls {
                            steps.push(json!({
                                "type": "function_call",
                                "id": c.id,
                                "name": c.name,
                                "arguments": c.arguments
                            }));
                        }
                    }
                }
            }
            ToolMessage::ToolResult {
                call_id,
                name,
                content,
            } => steps.push(json!({
                "type": "function_result",
                "call_id": call_id,
                "name": name,
                "result": content
            })),
            ToolMessage::FileResult {
                call_id,
                name,
                content,
                file,
            } => {
                steps.push(json!({
                    "type": "function_result",
                    "call_id": call_id,
                    "name": name,
                    "result": content
                }));
                pending_media.push(file_media_step(file));
            }
        }
    }
    flush_media(&mut steps, &mut pending_media);
    let system = if system.is_empty() {
        None
    } else {
        Some(system.join("\n\n"))
    };
    (system, steps)
}

// REQ-PAP-024 / DET-PAP-022: both SSE and canonical whole responses can
// omit the declared search mode. Fill only that absent discriminator; opaque
// signatures and explicitly supplied values must remain untouched.
fn normalize_replay_step(mut step: serde_json::Value) -> serde_json::Value {
    if step["type"] == "google_search_call" && step.get("search_type").is_none() {
        step["search_type"] = json!("web_search");
    }
    step
}

fn normalize_interaction_steps(value: &mut serde_json::Value) {
    if let Some(steps) = value["steps"].as_array_mut() {
        for step in steps.iter_mut() {
            let normalized = normalize_replay_step(std::mem::take(step));
            *step = normalized;
        }
    }
}

fn non_empty_signature(step: &serde_json::Value) -> bool {
    step.get("signature")
        .and_then(|value| value.as_str())
        .is_some_and(|sig| !sig.is_empty())
}

/// REQ-PAP-024 / DET-PAP-022 (issue #2254): Gemini 4 models carry their
/// replay signature on a preceding `thought` step (or on a `function_call`
/// itself). When SSE drops that `thought` step before emitting a
/// `function_call`, the call group has no signature to replay and Google
/// rejects the very next stateless turn with missing `thought_signature`.
fn calls_missing_replay_signature(steps: &[serde_json::Value]) -> bool {
    let mut group_signed = false;
    for step in steps {
        match step["type"].as_str() {
            Some("thought") if non_empty_signature(step) => {
                group_signed = true;
            }
            Some("function_call") => {
                if non_empty_signature(step) {
                    group_signed = true;
                } else if !group_signed {
                    return true;
                }
            }
            Some(kind) if kind.ends_with("_result") => {
                group_signed = false;
            }
            _ => {}
        }
    }
    false
}

fn merge_step_start(existing: &mut serde_json::Value, incoming: serde_json::Value) {
    if let (Some(dst), Some(src)) = (existing.as_object_mut(), incoming.as_object()) {
        for (key, value) in src {
            let missing_or_empty = match dst.get(key) {
                None | Some(serde_json::Value::Null) => true,
                Some(serde_json::Value::String(s)) => s.is_empty(),
                Some(serde_json::Value::Array(a)) => a.is_empty(),
                Some(serde_json::Value::Object(o)) => o.is_empty(),
                _ => false,
            };
            if missing_or_empty && !value.is_null() {
                dst.insert(key.clone(), value.clone());
            }
        }
    }
}

fn protocol_invalid_message(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("function response turn comes immediately after a function call turn")
        || message.contains("got function response")
        // REQ-PAP-024 / UT-PAP-567: stored search context may omit its mode.
        // Reconstruct once from the normalized signed steps, not the failed head.
        || message.contains("tool type of tool_call part does not match with tool call context")
        || (message.contains("missing") && message.contains("thought_signature"))
}

fn step_types(steps: &[serde_json::Value]) -> Vec<String> {
    steps
        .iter()
        .map(|step| step["type"].as_str().unwrap_or("unknown").to_string())
        .collect()
}

fn is_media_user_input(step: &serde_json::Value) -> bool {
    step["type"] == "user_input"
        && step["content"].as_array().is_some_and(|content| {
            content.iter().any(|part| {
                matches!(
                    part["type"].as_str(),
                    Some("image" | "audio" | "video" | "document")
                )
            })
        })
}

fn validate_function_io(
    steps: &[serde_json::Value],
    predecessor_calls: &[session::PendingCall],
    has_previous: bool,
) -> Result<(), LlmError> {
    let mut outstanding: std::collections::HashMap<(String, String), usize> =
        std::collections::HashMap::new();
    if has_previous {
        for call in predecessor_calls {
            *outstanding
                .entry((call.id.clone(), call.name.clone()))
                .or_default() += 1;
        }
    }
    let mut saw_result = false;
    for step in steps {
        match step["type"].as_str() {
            Some("function_call") => {
                if saw_result && outstanding.values().any(|count| *count > 0) {
                    return Err(LlmError::Protocol(
                        "Gemini function call arrived before every outstanding result".into(),
                    ));
                }
                let id = step["id"].as_str().unwrap_or_default().to_string();
                let name = step["name"].as_str().unwrap_or_default().to_string();
                if id.is_empty() || name.is_empty() {
                    return Err(LlmError::Protocol(
                        "Gemini function call is missing id or name".into(),
                    ));
                }
                *outstanding.entry((id, name)).or_default() += 1;
                saw_result = false;
            }
            Some("function_result") => {
                let id = step["call_id"].as_str().unwrap_or_default().to_string();
                let name = step["name"].as_str().unwrap_or_default().to_string();
                match outstanding.get_mut(&(id.clone(), name.clone())) {
                    Some(count) if *count > 0 => *count -= 1,
                    _ => {
                        return Err(LlmError::Protocol(format!(
                            "Gemini function result {name} has no matching function call"
                        )));
                    }
                }
                saw_result = true;
            }
            Some("user_input") if is_media_user_input(step) => {
                if outstanding.values().any(|count| *count > 0) {
                    return Err(LlmError::Protocol(
                        "Gemini media user_input arrived before every outstanding function result"
                            .into(),
                    ));
                }
            }
            Some("user_input") | Some("model_output")
                if outstanding.values().any(|count| *count > 0) =>
            {
                return Err(LlmError::Protocol(
                    "Gemini function response turn must follow the function call turn immediately"
                        .into(),
                ));
            }
            _ => {}
        }
    }
    if outstanding.values().any(|count| *count > 0)
        && (saw_result
            || (has_previous && steps.iter().any(|step| step["type"] == "function_result")))
    {
        return Err(LlmError::Protocol(
            "Gemini function results do not cover every outstanding call".into(),
        ));
    }
    if !has_previous
        && steps.iter().any(|step| step["type"] == "function_result")
        && !steps.iter().any(|step| step["type"] == "function_call")
    {
        return Err(LlmError::Protocol(
            "Gemini reconstruction cannot send function results without their signed calls".into(),
        ));
    }
    if !has_previous
        && steps.iter().any(|step| step["type"] == "function_result")
        && outstanding.values().any(|count| *count > 0)
    {
        return Err(LlmError::Protocol(
            "Gemini reconstruction cannot leave unmatched function calls".into(),
        ));
    }
    Ok(())
}

fn protocol_trace(kind: &str, previous: Option<&str>, steps: &[serde_json::Value], extra: &str) {
    if !crate::debug_enabled() {
        return;
    }
    let predecessor = previous
        .map(|id| crate::ledger::content_hash(id.as_bytes()))
        .unwrap_or_else(|| "none".into());
    let pairs: Vec<String> = steps
        .iter()
        .filter_map(|step| {
            let (kind, id, name) = match step["type"].as_str() {
                Some("function_call") => (
                    "call",
                    step["id"].as_str().unwrap_or_default(),
                    step["name"].as_str().unwrap_or_default(),
                ),
                Some("function_result") => (
                    "result",
                    step["call_id"].as_str().unwrap_or_default(),
                    step["name"].as_str().unwrap_or_default(),
                ),
                _ => return None,
            };
            Some(format!(
                "{kind}:{name}:{}",
                crate::ledger::content_hash(id.as_bytes())
            ))
        })
        .collect();
    eprintln!(
        "[papyrus-debug] gemini protocol: class={kind} predecessor={predecessor} steps={} pairs={} {extra}",
        step_types(steps).join(","),
        pairs.join(",")
    );
}

/// Build the full generateContent request body (DET-PAP-022 steps 2/3/3a/3b).
/// With `web_search`, the built-in Google Search tool is declared inside the
/// Build the full stateless interaction request body (DET-PAP-022 steps
/// 2/3/3a/3b, DD-068). Tools are a flat typed array; with `web_search` the
/// built-in `{"type":"google_search"}` combines natively with the function
/// declarations (no legacy combine toggle exists on this API). A configured
/// `thinking_level` travels as `generation_config.thinking_level`; the
/// deprecated `temperature`/`top_p`/`top_k` sampling parameters are never
/// sent (error-in-future for the Gemini 3.x generation). Every body sets
/// `store: false` — no conversation state is retained at Google.
pub(crate) fn request_body(
    model: &str,
    messages: &[ToolMessage],
    tools: &[ToolSpec],
    web_search: bool,
    thinking_level: Option<&str>,
) -> serde_json::Value {
    let (system, input) = build_input(messages);
    let mut tools_value: Vec<serde_json::Value> = Vec::new();
    if web_search {
        tools_value.push(json!({ "type": "google_search" }));
    }
    tools_value.extend(tools.iter().map(|t| {
        json!({
            "type": "function",
            "name": t.name,
            "description": t.description,
            "parameters": t.parameters
        })
    }));
    let mut body = json!({
        "model": model,
        "input": input,
        "tools": tools_value,
        "store": false,
    });
    if let Some(level) = thinking_level {
        body["generation_config"] = json!({
            "thinking_level": level,
            "thinking_summaries": "auto",
        });
    }
    if let Some(sys) = system {
        body["system_instruction"] = json!(sys);
    }
    body
}

/// Parse an Interactions API response into a tool-chat step (DET-PAP-022
/// step 4). Function calls take precedence over text; the first call's `meta`
/// carries the entire raw steps array so every signature — on thought,
/// built-in-tool, and function_call steps — survives the round trip verbatim.
pub(crate) fn parse_interaction_response(
    v: &serde_json::Value,
) -> Result<ToolChatResponse, LlmError> {
    if let Some(msg) = v["error"]["message"].as_str() {
        return Err(LlmError::Unavailable(format!("Gemini error: {msg}")));
    }
    let steps = v["steps"].as_array();
    let Some(steps) = steps.filter(|s| !s.is_empty()) else {
        let status = v["status"].as_str().unwrap_or("no steps");
        if status == "completed" {
            return Ok(ToolChatResponse::Message(String::new()));
        }
        return Err(LlmError::Protocol(format!(
            "Gemini interaction has no steps (status: {status})"
        )));
    };
    let mut calls: Vec<ToolCall> = Vec::new();
    let mut text = String::new();
    let mut saw_output = false;
    for (i, step) in steps.iter().enumerate() {
        match step["type"].as_str() {
            Some("function_call") => {
                let name = step["name"]
                    .as_str()
                    .ok_or_else(|| LlmError::Protocol("function_call without name".into()))?
                    .to_string();
                let id = step["id"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("call_{i}"));
                let arguments = step.get("arguments").cloned().unwrap_or_else(|| json!({}));
                calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                    meta: None,
                });
            }
            Some("model_output") => {
                saw_output = true;
                if let Some(content) = step["content"].as_array() {
                    for part in content {
                        if let Some(t) = part["text"].as_str() {
                            text.push_str(t);
                        }
                    }
                }
            }
            _ => {} // thought / built-in-tool steps: replayed via meta, not output
        }
    }
    if !calls.is_empty() {
        // The whole turn — thoughts, built-in-tool steps, calls — must replay
        // verbatim in stateless mode; carry it on the first call.
        calls[0].meta = Some(json!({ "steps": steps }));
        Ok(ToolChatResponse::Calls(calls))
    } else if saw_output || v["status"].as_str() == Some("completed") {
        Ok(ToolChatResponse::Message(text))
    } else {
        let status = v["status"].as_str().unwrap_or("unknown");
        let detail = if status == "incomplete" {
            format!("Gemini interaction has no usable steps (status: {status})")
        } else {
            format!(
                "Gemini interaction has no usable steps (status: {status}; steps: {})",
                step_types(steps).join(", ")
            )
        };
        Err(LlmError::Protocol(detail))
    }
}

/// The Interactions API states usage at the response root (DET-PAP-094,
/// verified against Google's reference 2026-07-23; cache reads 2026-07-30).
/// `total_tokens` is not the sum of the two named counts — it also covers
/// thought and tool-use tokens — so it is carried through rather than
/// recomputed. `total_cached_tokens` is what implicit caching served from
/// cache at a discount (DET-PAP-094 3a).
pub(crate) fn parse_usage(value: &serde_json::Value) -> Option<TokenUsage> {
    TokenUsage::from_fields(
        &value["usage"],
        "total_input_tokens",
        "total_output_tokens",
        Some("total_tokens"),
        super::token_count(&value["usage"], "total_cached_tokens"),
    )
}

/// Rebuild the raw steps array a non-streaming interaction would have carried,
/// from the Interactions SSE events (DET-PAP-022 3c, DD-127; event grammar and
/// the replay of an assembled turn verified live 2026-07-30). `step.start`
/// carries each step's skeleton; text deltas accumulate into `model_output`
/// content; `arguments_delta` fragments concatenate over a call's arguments;
/// `thought_signature` merges onto its step — the signature the stateless
/// replay of DD-068 depends on.
#[derive(Default)]
pub(crate) struct StreamAssembler {
    steps: Vec<serde_json::Value>,
    /// Per-step argument fragments, concatenated and parsed at `step.stop`.
    fragments: std::collections::HashMap<usize, String>,
    status: Option<String>,
    usage: Option<serde_json::Value>,
    terminal_steps: Option<Vec<serde_json::Value>>,
    /// Provider-acknowledged retained interaction ids. Gemini normally emits
    /// the same id at creation and completion; keeping both lets the caller
    /// durably own even a conflicting provider response before failing closed.
    ids: Vec<String>,
    terminal_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GeminiStreamDelta {
    Output(String),
    ReasoningSummary(String),
}

impl StreamAssembler {
    /// Digest one SSE payload into its provider-authorized display class.
    /// Model output and thought summaries stay separate; signatures remain
    /// replay-only and never become a display delta.
    pub(crate) fn apply(
        &mut self,
        payload: &serde_json::Value,
    ) -> Result<Option<GeminiStreamDelta>, LlmError> {
        match payload["event_type"].as_str() {
            Some("interaction.created") => {
                self.remember_id(&payload["interaction"]);
                Ok(None)
            }
            Some("step.start") => {
                let step = normalize_replay_step(payload["step"].clone());
                if let Some(index) = payload["index"].as_u64().map(|n| n as usize) {
                    if index < self.steps.len() {
                        if self.steps[index].is_null() {
                            let summary = thought_summary_text(&step);
                            self.steps[index] = step;
                            return Ok((!summary.is_empty())
                                .then_some(GeminiStreamDelta::ReasoningSummary(summary)));
                        }
                        merge_step_start(&mut self.steps[index], step);
                        return Ok(None);
                    }
                    while self.steps.len() < index {
                        self.steps.push(serde_json::Value::Null);
                    }
                }
                let summary = thought_summary_text(&step);
                self.steps.push(step);
                Ok((!summary.is_empty()).then_some(GeminiStreamDelta::ReasoningSummary(summary)))
            }
            Some("step.delta") => {
                let index = payload["index"].as_u64().unwrap_or_default() as usize;
                let Some(step) = self.steps.get_mut(index).filter(|s| !s.is_null()) else {
                    return Err(LlmError::Protocol(format!(
                        "Gemini stream delta for step {index} before its step.start"
                    )));
                };
                let delta = &payload["delta"];
                match delta["type"].as_str() {
                    Some("text") => {
                        let text = delta["text"].as_str().unwrap_or_default();
                        if step["type"] == "model_output" {
                            append_output_text(step, text);
                            return Ok(Some(GeminiStreamDelta::Output(text.to_string())));
                        }
                        Ok(None)
                    }
                    Some("arguments_delta") => {
                        self.fragments
                            .entry(index)
                            .or_default()
                            .push_str(delta["arguments"].as_str().unwrap_or_default());
                        Ok(None)
                    }
                    Some("thought_signature") => {
                        if let Some(sig) = delta
                            .get("signature")
                            .or_else(|| delta.get("thought_signature"))
                            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                        {
                            step["signature"] = sig.clone();
                        }
                        Ok(None)
                    }
                    // REQ-PAP-024 / DET-PAP-022: server tools carry their
                    // signatures and structured payload in same-type deltas,
                    // not thought_signature. Retain every supplied field for
                    // replay, including false/empty values and future fields,
                    // while never clobbering an existing non-empty signature.
                    Some(kind) if kind.ends_with("_call") || kind.ends_with("_result") => {
                        if step["type"].as_str() != Some(kind) {
                            return Err(LlmError::Protocol(format!(
                                "Gemini {kind} delta does not match step {index}"
                            )));
                        }
                        for (field, value) in delta.as_object().expect("typed delta object") {
                            if field == "signature"
                                && non_empty_signature(step)
                                && value.as_str().is_none_or(str::is_empty)
                            {
                                continue;
                            }
                            step[field] = value.clone();
                        }
                        Ok(None)
                    }
                    Some("thought_summary") => {
                        if delta["content"]["type"] != "text" {
                            return Ok(None);
                        }
                        let text = delta["content"]["text"].as_str().unwrap_or_default();
                        if step["type"] != "thought" || text.is_empty() {
                            return Ok(None);
                        }
                        append_thought_summary(step, text);
                        Ok(Some(GeminiStreamDelta::ReasoningSummary(text.to_string())))
                    }
                    _ => Ok(None),
                }
            }
            Some("step.stop") => {
                let index = payload["index"].as_u64().unwrap_or_default() as usize;
                if let Some(fragments) = self.fragments.remove(&index) {
                    let arguments: serde_json::Value =
                        serde_json::from_str(&fragments).map_err(|e| {
                            LlmError::Protocol(format!(
                                "invalid streamed Gemini function arguments: {e}"
                            ))
                        })?;
                    if let Some(step) = self.steps.get_mut(index) {
                        step["arguments"] = arguments;
                    }
                }
                Ok(None)
            }
            Some("interaction.completed") => {
                let interaction = &payload["interaction"];
                self.status = interaction["status"].as_str().map(str::to_string);
                self.usage = Some(interaction["usage"].clone());
                if let Some(steps) = interaction["steps"].as_array().filter(|s| !s.is_empty()) {
                    self.terminal_steps =
                        Some(steps.iter().cloned().map(normalize_replay_step).collect());
                }
                self.terminal_id = interaction["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_string);
                self.remember_id(interaction);
                Ok(None)
            }
            Some("error") => {
                let raw = payload["error"]["message"].as_str().unwrap_or("unknown");
                let error = LlmError::Unavailable(format!("Gemini error: {raw}"));
                // DET-PAP-403: Gemini's busy, internal, and continuation
                // protocol errors are recoverable in the dialog.
                let code = &payload["error"]["code"];
                let busy = code.as_str().is_some_and(crate::llm::transient_error_kind)
                    || code
                        .as_u64()
                        .and_then(|code| u16::try_from(code).ok())
                        .and_then(|code| reqwest::StatusCode::from_u16(code).ok())
                        .is_some_and(crate::llm::transient_status)
                    || protocol_invalid_message(raw);
                Err(if busy {
                    LlmError::transient(error)
                } else {
                    error
                })
            }
            // Status updates carry nothing beyond the created acknowledgement.
            _ => Ok(None),
        }
    }

    fn remember_id(&mut self, interaction: &serde_json::Value) {
        let Some(id) = interaction["id"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        if !self.ids.iter().any(|known| known == id) {
            self.ids.push(id.to_string());
        }
    }

    fn acknowledged_ids(&self) -> impl Iterator<Item = &str> {
        self.ids.iter().map(String::as_str)
    }

    fn conflicting_ids(&self) -> bool {
        self.ids.len() > 1
    }

    /// The assembled interaction in the exact non-streaming response shape,
    /// so the established parser — and therefore `ToolCall.meta` replay —
    /// consumes streamed and whole responses identically.
    /// The stored interaction id, when the request stored one.
    pub(crate) fn stored_id(&self) -> Option<String> {
        self.terminal_id
            .clone()
            .or_else(|| self.ids.first().cloned())
    }

    fn take_terminal_steps(&mut self) -> Option<Vec<serde_json::Value>> {
        self.terminal_steps.take()
    }

    pub(crate) fn finish(self) -> (serde_json::Value, Option<TokenUsage>) {
        let steps: Vec<serde_json::Value> =
            self.steps.into_iter().filter(|s| !s.is_null()).collect();
        let mut value = json!({
            "status": self.status.unwrap_or_else(|| "completed".into()),
            "steps": steps,
        });
        let usage = self.usage.map(|usage| {
            value["usage"] = usage;
            parse_usage(&value)
        });
        (value, usage.flatten())
    }
}

/// Append a text delta to a `model_output` step's single accumulated text
/// content part, creating the part exactly as the non-streaming shape has it.
fn append_output_text(step: &mut serde_json::Value, text: &str) {
    if !step["content"].is_array() {
        step["content"] = json!([{ "type": "text", "text": "" }]);
    }
    if let Some(part) = step["content"][0]["text"].as_str() {
        let mut whole = part.to_string();
        whole.push_str(text);
        step["content"][0]["text"] = json!(whole);
    }
}

fn thought_summary_text(step: &serde_json::Value) -> String {
    if step["type"] != "thought" {
        return String::new();
    }
    step["summary"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect()
}

fn append_thought_summary(step: &mut serde_json::Value, text: &str) {
    if !step["summary"].is_array() {
        step["summary"] = json!([]);
    }
    let summary = step["summary"].as_array_mut().expect("set to array");
    if let Some(part) = summary.last_mut().filter(|part| part["type"] == "text") {
        let mut whole = part["text"].as_str().unwrap_or_default().to_string();
        whole.push_str(text);
        part["text"] = json!(whole);
    } else {
        summary.push(json!({ "type": "text", "text": text }));
    }
}

/// One SSE line's JSON payload, or `None` for anything that is not a data
/// line ("event:" names, blanks) and for the terminal `[DONE]`.
pub(crate) fn sse_payload(line: &str) -> Result<Option<serde_json::Value>, LlmError> {
    let Some(data) = line.strip_prefix("data:") else {
        return Ok(None);
    };
    let data = data.trim();
    if data.is_empty() || data == "[DONE]" {
        return Ok(None);
    }
    serde_json::from_str(data)
        .map(Some)
        .map_err(|e| LlmError::Protocol(format!("invalid Gemini SSE JSON: {e}")))
}

#[async_trait::async_trait]
impl LlmClient for GeminiClient {
    async fn acquire_conversation_lease(
        &self,
        scope: super::ConversationScope<'_>,
    ) -> Option<Box<dyn super::ConversationLease>> {
        if self.chaining {
            Some(session::turn_lease(scope).await)
        } else {
            None
        }
    }

    async fn bind_conversation(
        &self,
        scope: super::ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Option<super::BoundConversation>, LlmError> {
        if !self.chaining {
            return Ok(None);
        }
        let mut client = self.clone_client();
        client.session = Some(Arc::new(session::Session::bind(self, scope, history)?));
        Ok(Some(super::BoundConversation {
            client: Arc::new(client),
            context: super::ConversationContext {
                history: super::HistoryAvailability::Included,
                requires_document_revision: true,
            },
        }))
    }

    fn finish_context_history(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        self.session
            .as_ref()
            .map_or(Ok(()), |session| session.finish(history))
    }

    fn unbound_helper_client(&self) -> Option<Arc<dyn LlmClient>> {
        let mut client = self.clone_client();
        client.session = None;
        Some(Arc::new(client))
    }

    fn persistent_context_identity(&self) -> Option<(String, String)> {
        Some((
            self.base_url.trim_end_matches('/').to_string(),
            crate::ledger::content_hash(self.api_key.as_bytes()),
        ))
    }

    async fn release_saved_context(&self, path: &std::path::Path) -> Result<(), LlmError> {
        session::release(self, path).await
    }

    async fn resume_saved_context(&self, path: &std::path::Path) -> Result<(), LlmError> {
        session::resume(self, path).await
    }

    fn retains_document_context(&self) -> bool {
        self.session.is_some()
    }

    fn context_cleanup_pending(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.cleanup_pending())
    }

    fn name(&self) -> String {
        format!("gemini/{}", self.model)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn context_window(&self) -> Option<u64> {
        self.context_window
    }

    fn with_thinking_override(&self, level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
        Some(Arc::new(
            self.clone_with_thinking(level.map(str::to_string)),
        ))
    }

    fn without_web_search(&self) -> Option<Arc<dyn LlmClient>> {
        Some(Arc::new(self.search_off()))
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let body = request_body(
            &self.model,
            &messages,
            tools,
            self.web_search,
            self.thinking_level.as_deref(),
        );
        self.background_step(body, None).await.map(|(step, _)| step)
    }

    /// DET-PAP-022 3c (DD-127): the same request with `stream: true`, the raw
    /// steps rebuilt from the SSE events so the established parser — and the
    /// stateless signed-step replay — see exactly the non-streaming shape.
    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let mut retried_missing = false;
        let mut retried_protocol = false;
        loop {
            let (request_messages, previous, pending_calls, session_request) =
                if let Some(session) = &self.session {
                    let plan = session.plan(&messages);
                    (
                        plan.messages,
                        plan.previous,
                        plan.pending_calls,
                        Some((Arc::clone(session), plan.covered)),
                    )
                } else {
                    (messages.clone(), None, Vec::new(), None)
                };
            let mut body = request_body(
                &self.model,
                &request_messages,
                tools,
                self.web_search,
                self.thinking_level.as_deref(),
            );
            let (system, _) = build_input(&messages);
            if let Some(system) = system {
                body["system_instruction"] = json!(system);
            }
            let steps = body["input"].as_array().cloned().unwrap_or_default();
            validate_function_io(&steps, &pending_calls, previous.is_some())?;
            protocol_trace(
                "request",
                previous.as_deref(),
                &steps,
                if retried_protocol {
                    "retry=protocol"
                } else if retried_missing {
                    "retry=missing"
                } else {
                    "retry=none"
                },
            );
            body["stream"] = json!(true);
            if session_request.is_some() {
                body["store"] = json!(true);
                if let Some(previous) = previous {
                    body["previous_interaction_id"] = json!(previous);
                }
            }
            match self.stream_step(body, streams, session_request).await {
                Ok((step, _)) => return Ok(step),
                Err(_error)
                    if !retried_missing
                        && self
                            .session
                            .as_ref()
                            .is_some_and(|session| session.take_missing_retry()) =>
                {
                    retried_missing = true;
                }
                Err(_error)
                    if !retried_protocol
                        && self
                            .session
                            .as_ref()
                            .is_some_and(|session| session.take_protocol_retry()) =>
                {
                    retried_protocol = true;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// DET-PAP-022 3d (DD-068 revised): one step against the turn's stored
    /// chain — `store: true`, only the uncovered suffix with assistant echoes
    /// skipped, `previous_interaction_id` once one exists, and the stored id
    /// recorded for the turn-end deletion.
    async fn chat_tools_chained(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        chain: &mut super::ChainState,
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        if !self.chaining {
            return self.chat_tools_stream(messages, tools, streams).await;
        }
        let (system, _) = build_input(&messages);
        loop {
            let reconstructing = chain.reconstructing();
            let request_messages = if reconstructing {
                messages.clone()
            } else {
                messages[chain.covered()..]
                    .iter()
                    .filter(|message| !matches!(message, ToolMessage::AssistantToolCalls(_)))
                    .cloned()
                    .collect()
            };
            let mut body = request_body(
                &self.model,
                &request_messages,
                tools,
                self.web_search,
                self.thinking_level.as_deref(),
            );
            body["stream"] = json!(true);
            body["store"] = json!(true);
            if let Some(system) = &system {
                body["system_instruction"] = json!(system);
            }
            if !reconstructing {
                if let Some(previous) = chain.previous() {
                    body["previous_interaction_id"] = json!(previous);
                }
            }
            let had_previous = body.get("previous_interaction_id").is_some();
            let result = self.stream_step(body, streams, None).await;
            // REQ-PAP-024 / UT-PAP-637: only an authoritative HTTP 400
            // rejection can safely rebuild this non-journaled per-turn chain.
            // SSE/transport failures can acknowledge state or emit output and
            // therefore keep their existing failure/cleanup behavior.
            if matches!(result.as_ref().err().map(LlmError::inner), Some(LlmError::Unavailable(message))
                if had_previous && message.starts_with("Gemini returned 400 Bad Request:")
                    && protocol_invalid_message(message))
                && chain.begin_reconstruction()
            {
                continue;
            }
            let (step, stored) = result?;
            let id = stored.ok_or_else(|| {
                LlmError::Protocol("Gemini stored no interaction id for a chained turn".into())
            })?;
            chain.advance(id, messages.len());
            return Ok(step);
        }
    }

    /// DD-068 revised: delete the turn's stored interactions, best-effort.
    async fn delete_chain(&self, ids: &[String]) {
        for id in ids {
            let outcome = self
                .http
                .delete(format!("{}/{id}", self.endpoint()))
                .header("x-goog-api-key", &self.api_key)
                .send()
                .await;
            if crate::debug_enabled() {
                match outcome {
                    Ok(response) => eprintln!(
                        "[papyrus-debug] gemini delete_chain: {} -> {}",
                        id,
                        response.status()
                    ),
                    Err(error) => {
                        eprintln!("[papyrus-debug] gemini delete_chain: {id} failed: {error}")
                    }
                }
            }
        }
    }

    fn supports_chaining(&self) -> bool {
        self.chaining && self.session.is_none()
    }

    /// Whole-document fallback path (unused while `supports_tools` is true):
    /// single non-streaming call, yielded as one item — permitted by the trait.
    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let mut body = json!({
            "model": self.model,
            "system_instruction": request.system,
            "input": request.user,
            "store": false,
        });
        if let Some(level) = self.thinking_level.as_deref() {
            body["generation_config"] = json!({
                "thinking_level": level,
                "thinking_summaries": "auto",
            });
        }
        let (step, _) = self.background_step(body, None).await?;
        match step.response {
            ToolChatResponse::Message(text) => Ok(Box::pin(futures::stream::iter(vec![Ok(text)]))),
            ToolChatResponse::Calls(_) => Err(LlmError::Protocol(
                "Gemini returned tool calls on the plain-chat path".into(),
            )),
        }
    }
}

impl GeminiClient {
    /// One streamed interaction: SSE assembly, sink discipline, and the stored
    /// id (shared by the stateless and chained paths — the body decides, the
    /// transport does not).
    ///
    /// REQ-PAP-021 / DET-PAP-012 (issue #1619): every streamed step is a
    /// streamed background interaction. Google ends one connection at 600 s,
    /// never the step: when the stream ends before the interaction completes,
    /// Papyrus reconnects to the same interaction and continues after the last
    /// event it received, so nothing is lost or shown twice.
    async fn stream_step(
        &self,
        mut body: serde_json::Value,
        streams: ToolStreamSinks<'_>,
        session_request: Option<(Arc<session::Session>, usize)>,
    ) -> Result<(ToolChatStep, Option<String>), LlmError> {
        let had_previous = body.get("previous_interaction_id").is_some();
        let expects_stored = body["store"].as_bool() == Some(true);
        let stateless = !expects_stored;
        body["stream"] = json!(true);
        body["background"] = json!(true);
        body["store"] = json!(true);
        let started = tokio::time::Instant::now();
        let mut request_guard = match session_request.as_ref() {
            Some((session, _)) => Some(session.begin()?),
            None => None,
        };
        let response = self
            .generation_request()
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach the Gemini API: {e}"
                )))
            })?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            let msg = error_message(&text);
            let definitive_missing = had_previous && matches!(status.as_u16(), 404 | 410);
            let protocol_invalid = protocol_invalid_message(&msg);
            protocol_trace(
                if protocol_invalid {
                    "http-protocol-invalid"
                } else if definitive_missing {
                    "http-missing"
                } else {
                    "http-error"
                },
                body.get("previous_interaction_id").and_then(|v| v.as_str()),
                &[],
                &format!("status={}", status.as_u16()),
            );
            if status.is_server_error() {
                drop(request_guard.take());
            } else if let Some(guard) = request_guard.take() {
                if protocol_invalid {
                    guard.protocol_invalid(true)?;
                } else {
                    guard.known_absent()?;
                }
            }
            if definitive_missing {
                if let Some((session, _)) = session_request.as_ref() {
                    session.expire_head()?;
                }
            }
            let error = LlmError::Unavailable(format!("Gemini returned {status}: {msg}"));
            return Err(if protocol_invalid {
                LlmError::transient(error)
            } else {
                LlmError::transient_if(status, error)
            });
        }
        let recover_sse = |error: LlmError,
                           guard: Option<session::RequestGuard>,
                           emitted_output: bool|
         -> Result<(), LlmError> {
            let protocol_invalid = protocol_invalid_message(&error.to_string());
            protocol_trace(
                if protocol_invalid {
                    "sse-protocol-invalid"
                } else {
                    "sse-error"
                },
                body.get("previous_interaction_id").and_then(|v| v.as_str()),
                &[],
                if emitted_output {
                    "output=yes"
                } else {
                    "output=no"
                },
            );
            if let Some(guard) = guard {
                if protocol_invalid || guard.has_acknowledged() {
                    guard.protocol_invalid(protocol_invalid && !emitted_output)?;
                }
            }
            Err(error)
        };
        let mut assembler = StreamAssembler::default();
        let mut reader = StreamReader::default();
        // REQ-PAP-047 (issue #1619): Google sends nothing while the model
        // thinks before its first step; the step is thinking from the start.
        reader.report(streams, ModelActivity::Thinking);
        let mut cleanup: Option<BackgroundCleanup> = None;
        let mut response = response;
        let mut idle_reconnects = 0;
        loop {
            let outcome = read_stream(
                response,
                self.stream_window,
                &mut assembler,
                &mut reader,
                streams,
                &mut request_guard,
            )
            .await;
            if stateless && cleanup.is_none() {
                if let Some(id) = assembler.ids.first() {
                    cleanup = Some(BackgroundCleanup {
                        http: self.http.clone(),
                        url: self.interaction_url(id),
                        api_key: self.api_key.clone(),
                        armed: true,
                    });
                }
            }
            let planned = matches!(outcome, StreamOutcome::Window);
            let interruption = match outcome {
                StreamOutcome::Ended if assembler.status.is_some() => break,
                StreamOutcome::Window => LlmError::transient(LlmError::Unavailable(
                    "Gemini stream connection window ended".into(),
                )),
                StreamOutcome::Ended => LlmError::transient(LlmError::Protocol(
                    "Gemini stream ended before the interaction completed".into(),
                )),
                StreamOutcome::Interrupted(error) => error,
                StreamOutcome::Failed(error) => {
                    return recover_sse(error, request_guard.take(), reader.emitted_output)
                        .map(|_| unreachable!());
                }
                StreamOutcome::Abort(error) => return Err(error),
            };
            let Some(id) = assembler.ids.first().cloned() else {
                if matches!(interruption, LlmError::Transient(ref inner)
                    if matches!(**inner, LlmError::Protocol(ref m) if m.starts_with("Gemini stream ended before")))
                {
                    // No interaction to resume: keep the established reading
                    // of a stream that simply ended.
                    break;
                }
                return recover_sse(interruption, request_guard.take(), reader.emitted_output)
                    .map(|_| unreachable!());
            };
            if crate::debug_enabled() {
                eprintln!(
                    "[papyrus-debug] gemini stream interrupted, resuming {id} after {:?}: {interruption}",
                    reader.last_event_id
                );
            }
            if !planned {
                reader.report(streams, ModelActivity::Reconnecting);
            }
            let mut planned = planned;
            response = loop {
                // A planned window end is not a failure: a model may think
                // silently for many windows.
                if std::mem::take(&mut reader.progressed) || planned {
                    idle_reconnects = 0;
                } else {
                    idle_reconnects += 1;
                    if idle_reconnects >= BACKGROUND_POLL_FAILURES
                        || started.elapsed() >= super::GENERATION_TIMEOUT
                    {
                        return recover_sse(
                            interruption,
                            request_guard.take(),
                            reader.emitted_output,
                        )
                        .map(|_| unreachable!());
                    }
                    tokio::time::sleep(self.background_poll).await;
                }
                match self
                    .resume_stream(&id, reader.last_event_id.as_deref())
                    .await
                {
                    Ok(response) => {
                        if let Some(activity) = reader.last_real.clone() {
                            reader.report(streams, activity);
                        }
                        break response;
                    }
                    Err(error) => {
                        planned = false;
                        if crate::debug_enabled() {
                            eprintln!("[papyrus-debug] gemini resume failed: {error}");
                        }
                    }
                }
            };
        }
        if assembler.conflicting_ids() {
            return Err(LlmError::Protocol(
                "Gemini returned conflicting interaction ids; every acknowledged object was retained for cleanup"
                    .into(),
            ));
        }
        if expects_stored && assembler.terminal_id.is_none() {
            return Err(LlmError::Protocol(
                "Gemini stream ended without a terminal interaction id".into(),
            ));
        }
        let stored = assembler.stored_id();
        let terminal_steps = assembler.take_terminal_steps();
        let (value, mut usage) = assembler.finish();
        let response = match parse_interaction_response(&value) {
            Ok(mut response) => {
                let missing_sig = matches!(response, ToolChatResponse::Calls(_))
                    && value["steps"]
                        .as_array()
                        .is_some_and(|steps| calls_missing_replay_signature(steps));
                if missing_sig {
                    let mut hydrated = false;
                    if let Some(steps) = terminal_steps {
                        let mut candidate = json!({
                            "status": value["status"],
                            "steps": steps,
                        });
                        strip_input_echo(&mut candidate, &body["input"]);
                        normalize_interaction_steps(&mut candidate);
                        if let Ok(parsed @ ToolChatResponse::Calls(_)) =
                            parse_interaction_response(&candidate)
                        {
                            if candidate["steps"]
                                .as_array()
                                .is_some_and(|s| !calls_missing_replay_signature(s))
                            {
                                response = parsed;
                                hydrated = true;
                            }
                        }
                    }
                    if !hydrated {
                        if let Some(id) = stored.as_deref() {
                            if let Ok(mut polled) = self.poll_interaction(id).await {
                                strip_input_echo(&mut polled, &body["input"]);
                                normalize_interaction_steps(&mut polled);
                                if let Ok(parsed @ ToolChatResponse::Calls(_)) =
                                    parse_interaction_response(&polled)
                                {
                                    let polled_steps = polled["steps"]
                                        .as_array()
                                        .map(Vec::as_slice)
                                        .unwrap_or(&[]);
                                    let sse_len =
                                        value["steps"].as_array().map(Vec::len).unwrap_or_default();
                                    if !calls_missing_replay_signature(polled_steps)
                                        || polled_steps.len() > sse_len
                                    {
                                        if usage.is_none() {
                                            usage = parse_usage(&polled);
                                        }
                                        protocol_trace(
                                            "hydrated-signature",
                                            body.get("previous_interaction_id")
                                                .and_then(|v| v.as_str()),
                                            polled_steps,
                                            "source=get",
                                        );
                                        response = parsed;
                                    }
                                }
                            }
                        }
                    }
                }
                response
            }
            Err(mut error) => {
                let mut recovered = None;
                if value["status"].as_str() == Some("requires_action") {
                    if let Some(steps) = terminal_steps {
                        let mut candidate = json!({
                            "status": "requires_action",
                            "steps": steps,
                        });
                        strip_input_echo(&mut candidate, &body["input"]);
                        if let Ok(parsed) = parse_interaction_response(&candidate) {
                            recovered = Some(parsed);
                        }
                    }
                    if recovered.is_none() {
                        if let Some(id) = stored.as_deref() {
                            if let Ok(mut polled) = self.poll_interaction(id).await {
                                strip_input_echo(&mut polled, &body["input"]);
                                normalize_interaction_steps(&mut polled);
                                match parse_interaction_response(&polled) {
                                    Ok(parsed) => {
                                        if usage.is_none() {
                                            usage = parse_usage(&polled);
                                        }
                                        recovered = Some(parsed);
                                    }
                                    Err(polled_err) => {
                                        protocol_trace(
                                            "unusable-polled",
                                            body.get("previous_interaction_id")
                                                .and_then(|v| v.as_str()),
                                            polled["steps"]
                                                .as_array()
                                                .map(Vec::as_slice)
                                                .unwrap_or(&[]),
                                            &format!(
                                                "status={}",
                                                polled["status"].as_str().unwrap_or("unknown")
                                            ),
                                        );
                                        error = polled_err;
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(parsed) = recovered {
                    parsed
                } else {
                    protocol_trace(
                        "unusable",
                        body.get("previous_interaction_id").and_then(|v| v.as_str()),
                        value["steps"].as_array().map(Vec::as_slice).unwrap_or(&[]),
                        &format!("status={}", value["status"].as_str().unwrap_or("unknown")),
                    );
                    // REQ-PAP-273 / DET-PAP-269: the terminal stored id resolves
                    // remote ownership independently of whether the terminal
                    // status/steps can be interpreted as a usable answer.
                    if let (Some(guard), Some(id)) = (request_guard.take(), stored.clone()) {
                        guard.known_unusable(id)?;
                    }
                    return Err(LlmError::transient(error));
                }
            }
        };
        if let Some(guard) = request_guard.take() {
            let id = stored.clone().ok_or_else(|| {
                LlmError::Protocol(
                    "Gemini stored no interaction id for a retained conversation".into(),
                )
            })?;
            let covered = session_request
                .as_ref()
                .map(|(_, covered)| *covered)
                .unwrap_or_default();
            match &response {
                ToolChatResponse::Calls(calls) => guard.pending_tools(id, covered, calls)?,
                ToolChatResponse::Message(_) => guard.completed(id, covered)?,
            }
        }
        if let Some(cleanup) = cleanup {
            cleanup.delete_now().await;
        }
        Ok((ToolChatStep::new(response, usage), stored))
    }

    /// DET-PAP-012 (issue #1619): the same interaction's event stream, after
    /// the last event already received.
    async fn resume_stream(
        &self,
        id: &str,
        after: Option<&str>,
    ) -> Result<reqwest::Response, LlmError> {
        let mut params = vec![("stream", "true")];
        if let Some(after) = after {
            params.push(("last_event_id", after));
        }
        let url = reqwest::Url::parse_with_params(&self.interaction_url(id), &params)
            .map_err(|e| LlmError::Protocol(format!("invalid Gemini resume URL: {e}")))?;
        let response = self
            .http
            .get(url)
            .header("x-goog-api-key", &self.api_key)
            .send()
            .await
            .map_err(|e| {
                LlmError::transient(LlmError::Unavailable(format!(
                    "cannot reach the Gemini API: {e}"
                )))
            })?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(LlmError::transient_if(
                status,
                LlmError::Unavailable(format!(
                    "Gemini returned {status}: {}",
                    error_message(&text)
                )),
            ));
        }
        Ok(response)
    }
}

/// How one connection's event stream ended (DET-PAP-012, issue #1619).
enum StreamOutcome {
    /// The connection closed normally.
    Ended,
    /// Papyrus ended the connection at its window (planned, resumable).
    Window,
    /// Google ended the connection (its deadline) or it dropped: resumable.
    Interrupted(LlmError),
    /// The step itself failed.
    Failed(LlmError),
    /// Local session bookkeeping failed; returned as is.
    Abort(LlmError),
}

/// Per-step reading state that survives a reconnect.
#[derive(Default)]
struct StreamReader {
    last_event_id: Option<String>,
    emitted_output: bool,
    /// An event was applied since the last reconnect.
    progressed: bool,
    last_activity: Option<ModelActivity>,
    /// The last activity other than reconnecting, restored after a resume.
    last_real: Option<ModelActivity>,
}

impl StreamReader {
    fn report(&mut self, streams: ToolStreamSinks<'_>, activity: ModelActivity) {
        if activity != ModelActivity::Reconnecting {
            self.last_real = Some(activity.clone());
        }
        if self.last_activity.as_ref() != Some(&activity) {
            (streams.activity)(activity.clone());
            self.last_activity = Some(activity);
        }
    }
}

/// REQ-PAP-047 (issue #1619): what a Gemini stream event says the model is doing.
fn activity_of(payload: &serde_json::Value) -> Option<ModelActivity> {
    match payload["event_type"].as_str() {
        Some("step.start") => match payload["step"]["type"].as_str() {
            Some("thought") => Some(ModelActivity::Thinking),
            Some("google_search_call") => Some(ModelActivity::Searching(None)),
            Some("model_output") | Some("function_call") => Some(ModelActivity::Writing),
            _ => None,
        },
        Some("step.delta") if payload["delta"]["type"] == "google_search_call" => payload["delta"]
            ["arguments"]["queries"]
            .get(0)
            .and_then(|query| query.as_str())
            .map(|query| ModelActivity::Searching(Some(query.to_string()))),
        _ => None,
    }
}

async fn read_stream(
    response: reqwest::Response,
    window: std::time::Duration,
    assembler: &mut StreamAssembler,
    reader: &mut StreamReader,
    streams: ToolStreamSinks<'_>,
    request_guard: &mut Option<session::RequestGuard>,
) -> StreamOutcome {
    let mut bytes = response.bytes_stream();
    let mut buffer = Vec::new();
    let closes = tokio::time::Instant::now() + window;
    loop {
        // DET-PAP-012 (issue #1619): a partial event left in the buffer is
        // received again after `last_event_id` on the next connection.
        let Ok(next) = tokio::time::timeout_at(closes, bytes.next()).await else {
            return StreamOutcome::Window;
        };
        let chunk = match next {
            Some(Ok(chunk)) => chunk,
            Some(Err(e)) => {
                return StreamOutcome::Interrupted(LlmError::transient(LlmError::Protocol(
                    format!("cannot read Gemini stream: {e}"),
                )));
            }
            None => break,
        };
        buffer.extend_from_slice(&chunk);
        while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=newline).collect();
            if let Some(outcome) = apply_line(&line, assembler, reader, streams, request_guard) {
                return outcome;
            }
        }
    }
    if !buffer.is_empty() {
        if let Some(outcome) = apply_line(&buffer, assembler, reader, streams, request_guard) {
            return outcome;
        }
    }
    StreamOutcome::Ended
}

fn apply_line(
    line: &[u8],
    assembler: &mut StreamAssembler,
    reader: &mut StreamReader,
    streams: ToolStreamSinks<'_>,
    request_guard: &mut Option<session::RequestGuard>,
) -> Option<StreamOutcome> {
    let line = match std::str::from_utf8(line) {
        Ok(line) => line.trim(),
        Err(e) => {
            return Some(StreamOutcome::Abort(LlmError::Protocol(format!(
                "invalid UTF-8 in Gemini stream: {e}"
            ))));
        }
    };
    let payload = match sse_payload(line) {
        Ok(Some(payload)) => payload,
        Ok(None) => return None,
        Err(error) => return Some(StreamOutcome::Abort(error)),
    };
    let delta = match assembler.apply(&payload) {
        Ok(delta) => delta,
        Err(error) if is_deadline_error(&error) => return Some(StreamOutcome::Interrupted(error)),
        Err(error) => return Some(StreamOutcome::Failed(error)),
    };
    reader.progressed = true;
    if let Some(id) = payload["event_id"].as_str() {
        reader.last_event_id = Some(id.to_string());
    }
    if let Some(activity) = activity_of(&payload) {
        reader.report(streams, activity);
    }
    if let Some(guard) = request_guard.as_mut() {
        for id in assembler.acknowledged_ids() {
            if let Err(error) = guard.acknowledge(id) {
                return Some(StreamOutcome::Abort(error));
            }
        }
    }
    match delta {
        Some(GeminiStreamDelta::Output(text)) => {
            reader.emitted_output = true;
            (streams.output)(&text);
        }
        Some(GeminiStreamDelta::ReasoningSummary(text)) => (streams.reasoning_summary)(&text),
        None => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_968_gemini_marks_temporary_failures() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
        // COUNTEREXAMPLE: a busy Gemini answer is not marked temporary, or
        // a refused request (400, 401) is.
        for (status, temporary) in crate::llm::UT_PAP_968_STATUSES {
            let base = crate::llm::status_endpoint(status).await;
            let client = GeminiClient::new(base, "gemini-test".into(), "key".into(), false, None);
            let error = client
                .chat_tools(vec![ToolMessage::User("hello".into())], &[])
                .await
                .expect_err("scripted failure");
            assert_eq!(error.is_transient(), temporary, "{status}: {error}");
        }
    }

    /// UT-PAP-027 (traces to DET-PAP-022)
    #[test]
    fn ut_pap_027_gemini_mapping_and_parsing() {
        // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
        // COUNTEREXAMPLE: Gemini 3.8 receives a deprecated parameter, loses a
        // call/result id or name, changes a modality, or ends on a model step.
        // --- build_input step mapping (UT-PAP-027 step 1) ---
        let messages = vec![
            ToolMessage::System("be helpful".into()),
            ToolMessage::User("edit the doc".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "c1".into(),
                name: "replace_element".into(),
                arguments: json!({ "id": "p2", "html": "<p>x</p>" }),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "c1".into(),
                name: "replace_element".into(),
                content: "ok: replace_element applied".into(),
            },
            ToolMessage::Assistant("done".into()),
        ];
        let (system, steps) = build_input(&messages);
        assert_eq!(
            system.as_deref(),
            Some("be helpful"),
            "system instruction extracted"
        );
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0]["type"], "user_input");
        assert_eq!(steps[0]["content"][0]["text"], "edit the doc");
        assert_eq!(
            steps[1]["type"], "function_call",
            "scripted calls reconstruct plain function_call steps"
        );
        assert_eq!(steps[1]["id"], "c1");
        assert_eq!(steps[1]["name"], "replace_element");
        assert_eq!(steps[1]["arguments"]["id"], "p2", "args preserved");
        assert_eq!(steps[2]["type"], "function_result");
        assert_eq!(steps[2]["call_id"], "c1");
        assert_eq!(steps[2]["name"], "replace_element");
        assert_eq!(steps[2]["result"], "ok: replace_element applied");
        assert_eq!(steps[3]["type"], "model_output");
        assert_eq!(steps[3]["content"][0]["text"], "done");

        let (_, matched_results) = build_input(&[
            ToolMessage::AssistantToolCalls(vec![
                ToolCall {
                    id: "call-a".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: None,
                },
                ToolCall {
                    id: "call-b".into(),
                    name: "replace_element".into(),
                    arguments: json!({"id":"p2","html":"<p>x</p>"}),
                    meta: None,
                },
            ]),
            ToolMessage::ToolResult {
                call_id: "call-a".into(),
                name: "get_outline".into(),
                content: "outline".into(),
            },
            ToolMessage::ToolResult {
                call_id: "call-b".into(),
                name: "replace_element".into(),
                content: "ok".into(),
            },
        ]);
        assert_eq!(matched_results.len(), 4, "two calls yield two results");
        assert_eq!(matched_results[2]["call_id"], "call-a");
        assert_eq!(matched_results[2]["name"], "get_outline");
        assert_eq!(matched_results[3]["call_id"], "call-b");
        assert_eq!(matched_results[3]["name"], "replace_element");

        // --- FileResult: function_result step + typed media part (step 1) ---
        let (_, file_steps) = build_input(&[ToolMessage::FileResult {
            call_id: "upload-1".into(),
            name: "upload_file".into(),
            content: "approved".into(),
            file: super::super::FileInput {
                name: "tiny.png".into(),
                mime_type: "image/png".into(),
                bytes: std::sync::Arc::new(vec![1, 2, 3]),
                page_range: None,
            },
        }]);
        assert_eq!(file_steps[0]["type"], "function_result");
        assert_eq!(file_steps[0]["call_id"], "upload-1");
        assert_eq!(file_steps[0]["name"], "upload_file");
        assert_eq!(file_steps[1]["type"], "user_input");
        assert_eq!(
            file_steps[1]["content"][0]["type"], "image",
            "image/* maps to the image part type"
        );
        assert_eq!(file_steps[1]["content"][0]["mime_type"], "image/png");
        assert_eq!(file_steps[1]["content"][0]["data"], "AQID");
        let (_, pdf_steps) = build_input(&[ToolMessage::FileResult {
            call_id: "upload-2".into(),
            name: "upload_file".into(),
            content: "approved".into(),
            file: super::super::FileInput {
                name: "doc.pdf".into(),
                mime_type: "application/pdf".into(),
                bytes: std::sync::Arc::new(vec![4]),
                page_range: None,
            },
        }]);
        assert_eq!(
            pdf_steps[1]["content"][0]["type"], "document",
            "application/pdf maps to the document part type"
        );
        for (mime_type, part_type) in [
            ("text/plain", "document"),
            ("image/png", "image"),
            ("audio/mpeg", "audio"),
            ("video/mp4", "video"),
            ("application/pdf", "document"),
        ] {
            let (_, family_steps) = build_input(&[ToolMessage::FileResult {
                call_id: format!("upload-{part_type}"),
                name: "upload_file".into(),
                content: "approved".into(),
                file: super::super::FileInput {
                    name: "sentinel".into(),
                    mime_type: mime_type.into(),
                    bytes: std::sync::Arc::new(vec![9]),
                    page_range: None,
                },
            }]);
            assert_eq!(family_steps[1]["content"][0]["type"], part_type);
            assert_eq!(family_steps[1]["content"][0]["mime_type"], mime_type);
        }

        // --- parse: function_call steps -> Calls, raw steps kept for replay
        //     (UT-PAP-027 steps 2/3) ---
        let v = json!({ "status": "completed", "steps": [
            { "type": "thought", "signature": "sig-thought" },
            { "type": "function_call", "id": "ix1", "name": "get_outline",
              "arguments": {}, "signature": "sig-abc" },
            { "type": "function_call", "id": "ix2", "name": "replace_element",
              "arguments": { "id": "p3", "html": "<p>y</p>" } }
        ] });
        match parse_interaction_response(&v).unwrap() {
            ToolChatResponse::Calls(calls) => {
                assert_eq!(calls.len(), 2);
                assert_eq!(calls[0].id, "ix1", "step id becomes the call id");
                assert_eq!(calls[0].name, "get_outline");
                assert_eq!(calls[1].arguments["id"], "p3");
                // Stateless mode requires the whole signed turn back verbatim;
                // the first call's meta carries every raw step.
                let (_, replayed) = build_input(&[ToolMessage::AssistantToolCalls(calls)]);
                assert_eq!(replayed.len(), 3, "all steps replayed, thought included");
                assert_eq!(replayed[0]["type"], "thought");
                assert_eq!(replayed[0]["signature"], "sig-thought");
                assert_eq!(
                    replayed[1]["signature"], "sig-abc",
                    "function_call signature replayed verbatim (400 without it)"
                );
                assert_eq!(replayed[1]["name"], "get_outline");
                assert_eq!(replayed[2]["name"], "replace_element");
            }
            _ => panic!("expected calls"),
        }

        // --- parse: model_output only -> Message (concatenated; thought ignored) ---
        let v = json!({ "status": "completed", "steps": [
            { "type": "thought", "signature": "s" },
            { "type": "model_output", "content": [
                { "type": "text", "text": "All " }, { "type": "text", "text": "done." }
            ] }
        ] });
        match parse_interaction_response(&v).unwrap() {
            ToolChatResponse::Message(m) => assert_eq!(m, "All done."),
            _ => panic!("expected message"),
        }

        // CONFORMANCE: REQ-PAP-013 / UT-PAP-027
        // COUNTEREXAMPLE: Gemini alone turns a successful tool-only terminal
        // response into an interrupted provider failure.
        for v in [
            json!({ "status": "completed", "steps": [] }),
            json!({ "status": "completed", "steps": [{ "type": "thought" }] }),
        ] {
            assert!(
                matches!(parse_interaction_response(&v), Ok(ToolChatResponse::Message(ref text)) if text.is_empty()),
                "successful no-prose completion is the provider-neutral empty message: {v}"
            );
        }

        // --- parse: error object -> Unavailable with Google's message ---
        let v = json!({ "error": { "code": 400, "message": "API key not valid." } });
        let err = parse_interaction_response(&v).unwrap_err();
        assert!(
            matches!(err, LlmError::Unavailable(ref m) if m.contains("API key not valid")),
            "got {err}"
        );

        // --- parse: no steps -> Protocol naming the status ---
        let v = json!({ "status": "failed", "steps": [] });
        let err = parse_interaction_response(&v).unwrap_err();
        assert!(
            matches!(err, LlmError::Protocol(ref m) if m.contains("failed")),
            "got {err}"
        );

        // --- parse: steps without output or calls -> Protocol naming status ---
        let v = json!({ "status": "incomplete", "steps": [{ "type": "thought" }] });
        let err = parse_interaction_response(&v).unwrap_err();
        assert!(
            matches!(err, LlmError::Protocol(ref m) if m.contains("incomplete")),
            "got {err}"
        );

        // --- trailing-step invariant (UT-PAP-027 step 6, DET-PAP-022 2) ---
        let (_, opening) = build_input(&[
            ToolMessage::System("be helpful".into()),
            ToolMessage::User("edit the doc".into()),
        ]);
        assert_eq!(opening.last().unwrap()["type"], "user_input");
        let (_, continuation) = build_input(&[
            ToolMessage::User("edit the doc".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "c1".into(),
                name: "get_outline".into(),
                arguments: json!({}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "c1".into(),
                name: "get_outline".into(),
                content: "outline".into(),
            },
        ]);
        assert_eq!(
            continuation.last().unwrap()["type"],
            "function_result",
            "tool-result continuations end on a non-model step"
        );

        // --- request body: web search on/off (UT-PAP-027 step 4, REQ-PAP-025) ---
        let messages = vec![ToolMessage::User("hi".into())];
        let tools = vec![ToolSpec {
            name: "get_outline".into(),
            description: "outline".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        }];
        let on = request_body("gemini-4.8-flash", &messages, &tools, true, None);
        assert_eq!(on["model"], "gemini-4.8-flash");
        assert_eq!(
            on["tools"][0],
            json!({ "type": "google_search" }),
            "built-in search combines natively in the flat tools array"
        );
        assert_eq!(on["tools"][1]["type"], "function");
        assert_eq!(
            on["tools"][1]["name"], "get_outline",
            "editing tools coexist"
        );
        assert!(
            on.get("tool_config").is_none(),
            "the legacy combine toggle does not exist on the Interactions API"
        );
        let off = request_body("gemini-4.8-flash", &messages, &tools, false, None);
        assert_eq!(off["tools"][0]["name"], "get_outline");
        assert!(
            off["tools"].as_array().unwrap().len() == 1 && off.get("tool_config").is_none(),
            "no search tool when disabled"
        );

        // --- UT-PAP-027 step 7: streamed assembly equals the whole shape ---
        let events = [
            json!({"interaction":{"id":"","status":"in_progress"},"event_type":"interaction.created"}),
            json!({"index":0,"step":{"type":"thought","summary":[{"type":"text","text":"Checking "}]},"event_type":"step.start"}),
            json!({"index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"the structure."}},"event_type":"step.delta"}),
            json!({"index":0,"delta":{"type":"text","text":"raw thought"},"event_type":"step.delta"}),
            json!({"index":0,"delta":{"signature":"sig-live","type":"thought_signature"},"event_type":"step.delta"}),
            json!({"index":0,"event_type":"step.stop"}),
            json!({"index":1,"step":{"id":"w9","type":"function_call","name":"write_note","arguments":{}},"event_type":"step.start"}),
            json!({"index":1,"delta":{"arguments":"{\"text\":\"riv","type":"arguments_delta"},"event_type":"step.delta"}),
            json!({"index":1,"delta":{"arguments":"ers\"}","type":"arguments_delta"},"event_type":"step.delta"}),
            json!({"index":1,"event_type":"step.stop"}),
            json!({"index":2,"step":{"type":"model_output"},"event_type":"step.start"}),
            json!({"index":2,"delta":{"text":"Noted ","type":"text"},"event_type":"step.delta"}),
            json!({"index":2,"delta":{"text":"down.","type":"text"},"event_type":"step.delta"}),
            json!({"index":2,"event_type":"step.stop"}),
            json!({"interaction":{"status":"completed","usage":{
                "total_input_tokens":57,"total_output_tokens":90,
                "total_cached_tokens":12,"total_tokens":862}},
                "event_type":"interaction.completed"}),
        ];
        let mut assembler = StreamAssembler::default();
        let mut output = String::new();
        let mut summary = String::new();
        for event in &events {
            if let Some(delta) = assembler.apply(event).expect("live-verified sequence") {
                match delta {
                    GeminiStreamDelta::Output(text) => output.push_str(&text),
                    GeminiStreamDelta::ReasoningSummary(text) => summary.push_str(&text),
                }
            }
        }
        // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
        // COUNTEREXAMPLE: summary, raw thought text, or signature contaminates
        // assistant output, or displayable summary text is dropped.
        assert_eq!(
            output, "Noted down.",
            "only model_output text reaches the sink — no signature, no arguments"
        );
        assert_eq!(summary, "Checking the structure.");
        let (assembled, usage) = assembler.finish();
        assert_eq!(assembled["steps"][0]["type"], "thought");
        assert_eq!(
            assembled["steps"][0]["summary"][0]["text"],
            "Checking the structure."
        );
        assert_eq!(
            assembled["steps"][0]["signature"], "sig-live",
            "the thought_signature delta merges onto its step"
        );
        assert_eq!(assembled["steps"][1]["name"], "write_note");
        assert_eq!(
            assembled["steps"][1]["arguments"]["text"], "rivers",
            "argument fragments concatenate and parse over the skeleton"
        );
        assert_eq!(assembled["steps"][2]["content"][0]["text"], "Noted down.");
        let usage = usage.expect("interaction.completed stated usage");
        assert_eq!(usage.total, Some(862));
        assert_eq!(usage.cached, Some(12));
        match parse_interaction_response(&assembled).unwrap() {
            ToolChatResponse::Calls(calls) => {
                assert_eq!(calls[0].id, "w9");
                // The assembled array rides meta for verbatim replay — the
                // shape whose live replay was verified 2026-07-30.
                let (_, replayed) = build_input(&[ToolMessage::AssistantToolCalls(calls)]);
                assert_eq!(replayed.len(), 3);
                assert_eq!(replayed[0]["signature"], "sig-live");
                assert_eq!(replayed[2]["type"], "model_output");
            }
            _ => panic!("expected calls"),
        }
        // A delta before its step.start is an explicit protocol error.
        let mut orphan = StreamAssembler::default();
        assert!(matches!(
            orphan.apply(
                &json!({"index":0,"delta":{"text":"x","type":"text"},"event_type":"step.delta"})
            ),
            Err(LlmError::Protocol(_))
        ));

        // --- request body: stateless + reasoning effort (step 5, DD-068) ---
        let leveled = request_body("gemini-4.8-flash", &messages, &tools, false, Some("high"));
        assert_eq!(leveled["generation_config"]["thinking_level"], "high");
        let yaml = GeminiClient::new(
            "https://configured.invalid".into(),
            "gemini-4.8-flash".into(),
            "key".into(),
            false,
            Some("high".into()),
        );
        let overridden = yaml.clone_with_thinking(Some("low".into()));
        let override_body = request_body(
            "gemini-4.8-flash",
            &messages,
            &tools,
            false,
            overridden.thinking_level(),
        );
        assert_eq!(override_body["generation_config"]["thinking_level"], "low");
        assert_eq!(yaml.thinking_level(), Some("high"));
        assert_eq!(leveled["generation_config"]["thinking_summaries"], "auto");
        assert!(
            on.get("generation_config").is_none(),
            "no generation_config without a configured thinking level"
        );
        for body in [&on, &off, &leveled] {
            assert_eq!(body["store"], false, "stateless mode on every request");
            assert!(
                body.get("previous_interaction_id").is_none(),
                "no server-side chaining (DD-068)"
            );
            for key in [
                "temperature",
                "top_p",
                "top_k",
                "candidate_count",
                "frequency_penalty",
                "presence_penalty",
                "thinking_budget",
            ] {
                assert!(
                    body.get(key).is_none()
                        && body
                            .get("generation_config")
                            .is_none_or(|c| c.get(key).is_none()),
                    "deprecated sampling parameter {key} must never be sent"
                );
            }
        }
    }

    /// UT-PAP-027 step 8 (DET-PAP-022 3d): the chained wire shape — store,
    /// previous id, suffix-only input with echoes skipped — and one DELETE per
    /// stored id at close.
    #[tokio::test]
    async fn ut_pap_027_chains_within_the_turn_and_deletes_at_close() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        #[derive(Clone, Default)]
        struct Seen {
            bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
            deletes: std::sync::Arc<AtomicUsize>,
        }
        async fn interactions(
            axum::extract::State(seen): axum::extract::State<Seen>,
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            let step = {
                let mut bodies = seen.bodies.lock().unwrap();
                bodies.push(body);
                bodies.len()
            };
            let frames = if step == 1 {
                vec![
                    json!({"index":0,"step":{"id":"c1","type":"function_call","name":"get_outline","arguments":{}},"event_type":"step.start"}),
                    json!({"index":0,"event_type":"step.stop"}),
                    json!({"interaction":{"id":"stored-1","status":"completed","usage":{
                        "total_input_tokens":10,"total_output_tokens":1,"total_tokens":11}},
                        "event_type":"interaction.completed"}),
                ]
            } else {
                vec![
                    json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                    json!({"index":0,"delta":{"text":"Done.","type":"text"},"event_type":"step.delta"}),
                    json!({"index":0,"event_type":"step.stop"}),
                    json!({"interaction":{"id":"stored-2","status":"completed","usage":{
                        "total_input_tokens":4,"total_output_tokens":1,"total_tokens":5}},
                        "event_type":"interaction.completed"}),
                ]
            };
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        async fn delete(
            axum::extract::State(seen): axum::extract::State<Seen>,
        ) -> axum::Json<serde_json::Value> {
            seen.deletes.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({}))
        }
        let seen = Seen::default();
        let app = axum::Router::new()
            .route("/v1beta/interactions", axum::routing::post(interactions))
            .route("/v1beta/interactions/{id}", axum::routing::delete(delete))
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = std::sync::Arc::new(
            GeminiClient::new(
                format!("http://{address}"),
                "gemini-4.8-flash".into(),
                "key".into(),
                false,
                None,
            )
            .with_chaining(true),
        );
        assert!(client.supports_chaining());
        let mut chain = super::super::ChainState::new(client.clone());
        let sink = |_: &str| {};
        let mut messages = vec![
            ToolMessage::System("be helpful".into()),
            ToolMessage::User("edit".into()),
        ];
        let step = client
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("opening chained step");
        let ToolChatResponse::Calls(calls) = step.response else {
            panic!("calls")
        };
        // The loop's shape: echo the calls, then feed the result back.
        messages.push(ToolMessage::AssistantToolCalls(calls));
        messages.push(ToolMessage::ToolResult {
            call_id: "c1".into(),
            name: "get_outline".into(),
            content: "outline".into(),
        });
        let step = client
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("chained continuation");
        assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "Done."));

        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(bodies[0]["store"], true, "the opening call stores");
        assert!(
            bodies[0].get("previous_interaction_id").is_none(),
            "nothing to reference yet"
        );
        assert_eq!(
            bodies[0]["input"].as_array().unwrap().len(),
            1,
            "the user step"
        );
        assert_eq!(bodies[1]["store"], true);
        assert_eq!(
            bodies[1]["previous_interaction_id"], "stored-1",
            "the continuation references the stored turn"
        );
        let continuation = bodies[1]["input"].as_array().unwrap();
        assert_eq!(
            continuation.len(),
            1,
            "suffix only: the tool result, with the assistant echo skipped"
        );
        assert_eq!(continuation[0]["type"], "function_result");
        assert_eq!(
            bodies[1]["system_instruction"], "be helpful",
            "the system instruction is re-specified per call"
        );

        chain.close().await;
        assert_eq!(
            seen.deletes.load(Ordering::SeqCst),
            2,
            "every stored id from the turn is deleted, not only the last"
        );
    }

    /// UT-PAP-027 step 9 (DET-PAP-022): actual chained suffix and complete
    /// fresh inline bytes reach admission before the fixture acknowledges them.
    #[tokio::test]
    async fn ut_pap_027_chained_files_submit_only_the_suffix() {
        #[derive(Debug)]
        struct Admission {
            method: String,
            path: String,
            content_type: String,
            api_key: String,
            declared_bytes: usize,
            consumed_bytes: usize,
            body: serde_json::Value,
        }
        #[derive(Default)]
        struct Seen {
            acknowledgements: std::sync::Mutex<Vec<Option<Admission>>>,
            deletes: std::sync::Mutex<Vec<String>>,
            unexpected: std::sync::Mutex<Vec<(String, String)>>,
        }
        async fn interactions(
            axum::extract::State(seen): axum::extract::State<std::sync::Arc<Seen>>,
            request: axum::extract::Request,
        ) -> axum::response::Response {
            // CONFORMANCE: REQ-PAP-084 / UT-PAP-027
            // COUNTEREXAMPLE: an SSE acknowledgement drops an unread large
            // upload; a successful small suffix hides incomplete fresh admission.
            let admission = {
                let method = request.method().to_string();
                let path = request.uri().path().to_string();
                let content_type = request.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .to_string();
                let api_key = request.headers()["x-goog-api-key"]
                    .to_str()
                    .unwrap()
                    .to_string();
                let declared_bytes = request.headers()["content-length"]
                    .to_str()
                    .unwrap()
                    .parse()
                    .unwrap();
                // Read the actual transport before SSE. Request avoids Json's
                // default extractor ceiling; usize::MAX imposes no fixture cap.
                let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
                    .await
                    .expect("complete loopback upload");
                let consumed_bytes = bytes.len();
                let body = serde_json::from_slice(&bytes).expect("complete request JSON");
                Some(Admission {
                    method,
                    path,
                    content_type,
                    api_key,
                    declared_bytes,
                    consumed_bytes,
                    body,
                })
            };
            // Keep this receipt before response construction. Reintroducing
            // the original undrained handler records None and fails admission.
            let index = {
                let mut acknowledgements = seen.acknowledgements.lock().unwrap();
                acknowledgements.push(admission);
                acknowledgements.len()
            };
            let frames = [
                json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                json!({"index":0,"delta":{"text":"Done.","type":"text"},"event_type":"step.delta"}),
                json!({"index":0,"event_type":"step.stop"}),
                json!({"interaction":{"id":format!("stored-{index}"),"status":"completed"},"event_type":"interaction.completed"}),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        async fn delete(
            axum::extract::State(seen): axum::extract::State<std::sync::Arc<Seen>>,
            axum::extract::Path(id): axum::extract::Path<String>,
        ) -> axum::Json<serde_json::Value> {
            seen.deletes.lock().unwrap().push(id);
            axum::Json(json!({}))
        }
        async fn unexpected(
            axum::extract::State(seen): axum::extract::State<std::sync::Arc<Seen>>,
            request: axum::extract::Request,
        ) -> axum::http::StatusCode {
            seen.unexpected.lock().unwrap().push((
                request.method().to_string(),
                request.uri().path().to_string(),
            ));
            axum::http::StatusCode::NOT_FOUND
        }
        let seen = std::sync::Arc::new(Seen::default());
        let app = axum::Router::new()
            .route("/v1beta/interactions", axum::routing::post(interactions))
            .route("/v1beta/interactions/{id}", axum::routing::delete(delete))
            .fallback(unexpected)
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = std::sync::Arc::new(
            GeminiClient::new(
                format!("http://{address}"),
                "gemini-4.8-flash".into(),
                "key".into(),
                false,
                None,
            )
            .with_chaining(true),
        );
        let output = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |text: &str| output.lock().unwrap().push(text.to_owned());

        // The provider already holds two original 60 MiB files (120 MiB
        // together). A shared buffer preserves both declared payloads cheaply;
        // no former local per-file or aggregate ceiling may reject the suffix.
        let bulk = std::sync::Arc::new(vec![0u8; 60 * 1024 * 1024]);
        let sent = |call_id: &str| ToolMessage::FileResult {
            call_id: call_id.into(),
            name: "upload_file".into(),
            content: "approved".into(),
            file: super::super::FileInput {
                name: format!("{call_id}.txt"),
                mime_type: "text/plain".into(),
                bytes: bulk.clone(),
                page_range: None,
            },
        };
        let messages = vec![
            ToolMessage::User("summarise them".into()),
            sent("f1"),
            sent("f2"),
            ToolMessage::ToolResult {
                call_id: "c1".into(),
                name: "get_outline".into(),
                content: "outline".into(),
            },
        ];
        let mut chain = super::super::ChainState::new(client.clone());
        chain.advance("stored-0".into(), 3);
        let continuation = client
            .chat_tools_chained(
                messages.clone(),
                &[],
                &mut chain,
                ToolStreamSinks::output_only(&sink),
            )
            .await;
        assert!(
            seen.acknowledgements
                .lock()
                .unwrap()
                .iter()
                .all(Option::is_some),
            "every SSE acknowledgement must follow complete request body admission"
        );
        let continuation = continuation.expect("provider accepts uncovered suffix");
        assert!(
            matches!(continuation.response, ToolChatResponse::Message(ref text) if text == "Done.")
        );
        assert!(continuation.usage.is_none());
        assert!(!continuation.local);
        assert_eq!(continuation.call_id.len(), 32);
        assert!(continuation.telemetry.is_empty());
        assert_eq!(chain.previous(), Some("stored-1"));
        assert_eq!(chain.covered(), 4);
        {
            let acknowledgements = seen.acknowledgements.lock().unwrap();
            assert_eq!(acknowledgements.len(), 1);
            let receipt = acknowledgements[0].as_ref().unwrap();
            assert_eq!(
                receipt.body,
                json!({"model":"gemini-4.8-flash","tools":[],"store":true,"stream":true,"background":true,
                "previous_interaction_id":"stored-0","input":[{"type":"function_result","call_id":"c1","name":"get_outline","result":"outline"}]})
            );
            assert_eq!(receipt.declared_bytes, receipt.consumed_bytes);
            assert_eq!(
                receipt.consumed_bytes,
                serde_json::to_vec(&receipt.body).unwrap().len()
            );
            assert_eq!(receipt.method, "POST");
            assert_eq!(receipt.path, "/v1beta/interactions");
            assert_eq!(receipt.content_type, "application/json");
            assert_eq!(receipt.api_key, "key");
        }
        assert!(
            seen.deletes.lock().unwrap().is_empty(),
            "stored prefix lives through continuation"
        );

        // A fresh 60 MiB PDF is submitted whole. Google's real service owns
        // size acceptance; this credential-free endpoint proves transport only.
        let mut fresh = super::super::ChainState::new(client.clone());
        let fresh_messages = vec![ToolMessage::FileResult {
            call_id: "c2".into(),
            name: "upload_file".into(),
            content: "approved".into(),
            file: super::super::FileInput {
                name: "huge.pdf".into(),
                mime_type: "application/pdf".into(),
                bytes: bulk.clone(),
                page_range: None,
            },
        }];
        let step = client
            .chat_tools_chained(
                fresh_messages,
                &[],
                &mut fresh,
                ToolStreamSinks::output_only(&sink),
            )
            .await;
        // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
        // COUNTEREXAMPLE: missing/truncated inline PDF bytes are acknowledged,
        // or a size ceiling refuses this complete original before the endpoint.
        assert!(
            seen.acknowledgements
                .lock()
                .unwrap()
                .iter()
                .all(Option::is_some),
            "every SSE acknowledgement must follow complete request body admission"
        );
        let step = step.expect("provider accepts complete 60 MiB PDF transport");
        assert!(matches!(step.response, ToolChatResponse::Message(ref text) if text == "Done."));
        assert!(step.usage.is_none());
        assert!(!step.local);
        assert_eq!(step.call_id.len(), 32);
        assert_ne!(step.call_id, continuation.call_id);
        assert!(step.telemetry.is_empty());
        assert_eq!(fresh.previous(), Some("stored-2"));
        assert_eq!(fresh.covered(), 1);
        {
            let acknowledgements = seen.acknowledgements.lock().unwrap();
            assert_eq!(
                acknowledgements.len(),
                2,
                "one suffix and one fresh request, no retry"
            );
            let receipt = acknowledgements[1].as_ref().unwrap();
            let body = &receipt.body;
            let keys = |value: &serde_json::Value| {
                let mut keys = value
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>();
                keys.sort();
                keys
            };
            assert_eq!(
                keys(body),
                ["background", "input", "model", "store", "stream", "tools"]
            );
            assert_eq!(body["model"], "gemini-4.8-flash");
            assert_eq!(body["store"], true);
            assert_eq!(body["stream"], true);
            assert_eq!(body["tools"], json!([]));
            assert_eq!(body["input"].as_array().unwrap().len(), 2);
            assert_eq!(
                body["input"][0],
                json!({"type":"function_result","call_id":"c2","name":"upload_file","result":"approved"})
            );
            let media = &body["input"][1];
            assert_eq!(keys(media), ["content", "type"]);
            assert_eq!(media["type"], "user_input");
            assert_eq!(media["content"].as_array().unwrap().len(), 1);
            let part = &media["content"][0];
            assert_eq!(keys(part), ["data", "mime_type", "type"]);
            assert_eq!(part["type"], "document");
            assert_eq!(part["mime_type"], "application/pdf");
            let encoded = part["data"].as_str().unwrap();
            assert_eq!(
                encoded.len(),
                80 * 1024 * 1024,
                "complete base64 of original 60 MiB"
            );
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap();
            assert!(
                decoded.as_slice() == bulk.as_slice(),
                "every original PDF byte survives transport"
            );
            assert_eq!(receipt.declared_bytes, receipt.consumed_bytes);
            assert_eq!(
                receipt.consumed_bytes,
                serde_json::to_vec(body).unwrap().len()
            );
            assert!(
                receipt.consumed_bytes > encoded.len(),
                "metadata accompanies complete bytes"
            );
            assert_eq!(receipt.method, "POST");
            assert_eq!(receipt.path, "/v1beta/interactions");
            assert_eq!(receipt.content_type, "application/json");
            assert_eq!(receipt.api_key, "key");
        }
        assert_eq!(*output.lock().unwrap(), ["Done.", "Done."]);
        assert!(seen.deletes.lock().unwrap().is_empty());
        fresh.close().await;
        chain.close().await;
        assert_eq!(
            *seen.deletes.lock().unwrap(),
            ["stored-2", "stored-0", "stored-1"]
        );
        assert!(fresh.previous().is_none());
        assert!(chain.previous().is_none());
        assert!(
            seen.unexpected.lock().unwrap().is_empty(),
            "no separate file upload/delete endpoint"
        );
        server.abort();
    }

    /// UT-PAP-027 step 7, end to end: `chat_tools_stream` against a local SSE
    /// mock speaking the live-verified event grammar.
    #[tokio::test]
    async fn ut_pap_027_streams_tool_steps_over_sse() {
        async fn interactions(
            axum::Json(body): axum::Json<serde_json::Value>,
        ) -> axum::response::Response {
            assert_eq!(body["stream"], true, "the streamed path asks to stream");
            // DET-PAP-012 (issue #1619): a stateless step is a streamed
            // background interaction, deleted once read.
            assert_eq!(body["background"], true);
            assert_eq!(body["store"], true);
            let frames = [
                json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                json!({"index":0,"delta":{"text":"All ","type":"text"},"event_type":"step.delta"}),
                json!({"index":0,"delta":{"text":"done.","type":"text"},"event_type":"step.delta"}),
                json!({"index":0,"event_type":"step.stop"}),
                json!({"interaction":{"status":"completed","usage":{
                    "total_input_tokens":10,"total_output_tokens":2,"total_tokens":12}},
                    "event_type":"interaction.completed"}),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        let app =
            axum::Router::new().route("/v1beta/interactions", axum::routing::post(interactions));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key".into(),
            false,
            None,
        );
        let seen = std::sync::Mutex::new(Vec::<String>::new());
        let sink = |text: &str| seen.lock().unwrap().push(text.to_string());
        let step = client
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("streamed step");
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            ["All ", "done."],
            "text deltas reach the sink in order"
        );
        assert!(
            matches!(step.response, ToolChatResponse::Message(ref text) if text == "All done.")
        );
        assert_eq!(step.usage.expect("usage stated").total, Some(12));
    }

    #[tokio::test]
    async fn ut_pap_480_incomplete_terminal_id_is_cleanup_owned_and_retryable() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-480
        // COUNTEREXAMPLE: the thought-only incomplete terminal is parsed but marks its
        // known interaction uncertain, promotes it, loses cleanup ownership,
        // or lets an ID-less interruption retry as if ownership were known.
        use axum::{
            extract::{Path as AxumPath, State},
            http::HeaderMap,
            routing::{delete, post},
            Router,
        };
        use std::sync::Mutex;

        async fn incomplete() -> axum::response::Response {
            let frames = [
                json!({
                    "index": 0,
                    "step": {
                        "id": "thought-683",
                        "type": "thought",
                        "summary": [{"type": "text", "text": "unfinished"}]
                    },
                    "event_type": "step.start"
                }),
                json!({"index": 0, "event_type": "step.stop"}),
                json!({
                    "interaction": {
                        "id": "interaction-incomplete-683",
                        "status": "incomplete",
                        "usage": {
                            "total_input_tokens": 31,
                            "total_output_tokens": 7,
                            "total_tokens": 38
                        }
                    },
                    "event_type": "interaction.completed"
                }),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }

        async fn remove(
            State(deleted): State<Arc<Mutex<Vec<String>>>>,
            headers: HeaderMap,
            AxumPath(id): AxumPath<String>,
        ) -> axum::http::StatusCode {
            assert_eq!(headers["x-goog-api-key"], "key-683");
            deleted.lock().unwrap().push(id);
            axum::http::StatusCode::NO_CONTENT
        }

        let deleted = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/v1beta/interactions", post(incomplete))
            .route("/v1beta/interactions/{id}", delete(remove))
            .with_state(Arc::clone(&deleted));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-683",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-683".into(),
            false,
            Some("high".into()),
        )
        .with_chaining(true);
        let seeded = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        seeded
            .begin()
            .unwrap()
            .completed("interaction-prior-683".into(), 1)
            .unwrap();
        let rebound = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        let mut bound = owner.clone_client();
        bound.session = Some(rebound);
        let sink = |_: &str| {};
        let error = bound
            .chat_tools_stream(
                vec![ToolMessage::User("apply the ambiguous edit".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("thought-only incomplete terminal is not a usable answer");
        assert!(
            error
                .to_string()
                .contains("no usable steps (status: incomplete)"),
            "the provider-incomplete result remains distinguishable: {error}"
        );

        let path = session::document_path(scope);
        let saved = session::read(&path).unwrap().unwrap();
        assert_eq!(saved.version, 2, "version");
        assert_eq!(saved.endpoint, format!("http://{address}"), "endpoint");
        assert_eq!(
            saved.account,
            crate::ledger::content_hash(b"key-683"),
            "account fingerprint"
        );
        assert_eq!(saved.model, "gemini-4.8-flash", "model");
        assert_eq!(
            saved.history_digest,
            crate::ledger::content_hash(b"[]"),
            "canonical history digest"
        );
        assert_eq!(saved.head, None, "an incomplete interaction is not a head");
        assert_eq!(
            saved.owned,
            Vec::<String>::new(),
            "active ownership invalidated"
        );
        assert_eq!(
            saved.cleanup,
            ["interaction-prior-683", "interaction-incomplete-683"],
            "the prior chain and known incomplete child are cleanup-owned once"
        );
        assert!(
            !saved.in_flight,
            "terminal event resolves the request flight"
        );
        assert!(
            !saved.uncertain,
            "the terminal id resolves remote ownership"
        );

        session::resume(&owner, &path).await.unwrap();
        assert_eq!(
            deleted.lock().unwrap().as_slice(),
            ["interaction-prior-683", "interaction-incomplete-683"],
            "cleanup authenticates and deletes every invalidated interaction"
        );
        let cleaned = session::read(&path).unwrap().unwrap();
        assert_eq!(cleaned.head, None, "cleaned head");
        assert_eq!(cleaned.owned, Vec::<String>::new(), "cleaned ownership");
        assert_eq!(cleaned.cleanup, Vec::<String>::new(), "drained cleanup");
        assert!(!cleaned.in_flight, "cleaned flight");
        assert!(!cleaned.uncertain, "cleaned certainty");
        let recovered = session::Session::bind(&owner, scope, &[]).unwrap();
        let plan = recovered.plan(&[ToolMessage::User("try again".into())]);
        assert_eq!(
            plan.previous, None,
            "retry starts without the invalidated head"
        );
        assert_eq!(plan.messages, [ToolMessage::User("try again".into())]);

        let interrupted_scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-interrupted-683",
        };
        let interrupted = Arc::new(session::Session::bind(&owner, interrupted_scope, &[]).unwrap());
        drop(interrupted.begin().unwrap());
        let unresolved = session::read(&session::document_path(interrupted_scope))
            .unwrap()
            .unwrap();
        assert_eq!(unresolved.head, None, "interrupted head");
        assert_eq!(
            unresolved.owned,
            Vec::<String>::new(),
            "interrupted ownership"
        );
        assert_eq!(unresolved.cleanup, Vec::<String>::new(), "no invented id");
        assert!(!unresolved.in_flight, "drop clears the local flight flag");
        assert!(
            unresolved.unresolved_ownership,
            "ID-less transport stays fail-closed"
        );
        assert!(
            !unresolved.uncertain,
            "an ended ID-less request is not in-flight uncertain"
        );
        let interrupted_bind = session::Session::bind(&owner, interrupted_scope, &[]).unwrap();
        assert!(
            interrupted_bind.snapshot().unresolved_ownership,
            "ID-less interruption remains unresolved_ownership"
        );
        assert_eq!(
            interrupted_bind
                .plan(&[ToolMessage::User("try again".into())])
                .previous,
            None,
            "an ID-less first request still has no native predecessor"
        );
    }

    #[test]
    fn ut_pap_480_created_event_acknowledges_retained_interaction() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-480
        // COUNTEREXAMPLE: Gemini acknowledges a retained interaction before Stop,
        // but Papyrus discards its id and permanently marks ownership uncertain.
        let mut assembler = StreamAssembler::default();
        assembler
            .apply(&json!({
                "interaction": {
                    "id": "interaction-created-683",
                    "status": "in_progress"
                },
                "event_type": "interaction.created"
            }))
            .expect("created event");

        assert_eq!(
            assembler.stored_id().as_deref(),
            Some("interaction-created-683"),
            "the earliest authoritative id must survive cancellation of the stream"
        );
    }

    #[test]
    fn ut_pap_480_created_and_terminal_id_conflicts_retain_both() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-480
        // COUNTEREXAMPLE: duplicate acknowledgements multiply cleanup work or
        // a conflicting terminal id replaces and loses the created object.
        let created = json!({
            "interaction": {"id": "interaction-created-683", "status": "in_progress"},
            "event_type": "interaction.created"
        });
        let mut assembler = StreamAssembler::default();
        assembler.apply(&created).unwrap();
        assembler.apply(&created).unwrap();
        assert_eq!(
            assembler.acknowledged_ids().collect::<Vec<_>>(),
            ["interaction-created-683"]
        );
        assembler
            .apply(&json!({
                "interaction": {
                    "id": "interaction-terminal-683",
                    "status": "completed",
                    "usage": {}
                },
                "event_type": "interaction.completed"
            }))
            .unwrap();
        assert!(assembler.conflicting_ids());
        assert_eq!(
            assembler.acknowledged_ids().collect::<Vec<_>>(),
            ["interaction-created-683", "interaction-terminal-683"]
        );
    }

    #[tokio::test]
    async fn ut_pap_480_cancelled_stream_persists_created_id_before_yield() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-480
        // COUNTEREXAMPLE: the transport parses interaction.created but yields
        // before journaling it, so UI Stop drops the request into uncertainty.
        use axum::{body::Body, routing::post, Router};
        use futures::StreamExt;
        use std::convert::Infallible;

        async fn created_then_hang() -> axum::response::Response {
            let created = futures::stream::once(async {
                Ok::<_, Infallible>(
                    concat!(
                        "data: {\"event_type\":\"interaction.created\",\"interaction\":{\"id\":\"interaction-stop-transport-683\",\"status\":\"in_progress\"}}\n\n",
                        "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"model_output\"}}\n\n",
                        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"text\",\"text\":\"Acknowledged\"}}\n\n",
                    ),
                )
            });
            let never = futures::stream::pending::<Result<&'static str, Infallible>>();
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(created.chain(never)))
                .unwrap()
        }

        let app = Router::new().route("/v1beta/interactions", post(created_then_hang));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-stop-transport-683",
        };
        let client = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-683".into(),
            false,
            None,
        );
        let session = Arc::new(session::Session::bind(&client, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-parent-transport-683".into(), 1)
            .unwrap();
        let body = json!({
            "model": "gemini-4.8-flash",
            "input": "stop me",
            "store": true,
            "stream": true
        });
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-480
        // COUNTEREXAMPLE: wall-clock cancellation fires before the created
        // event arrives under suite load, so no acknowledgement was exercised.
        let observed = tokio::sync::Notify::new();
        let sink = |text: &str| {
            assert_eq!(text, "Acknowledged");
            observed.notify_one();
        };
        {
            let stream = client.stream_step(
                body,
                ToolStreamSinks::output_only(&sink),
                Some((Arc::clone(&session), 2)),
            );
            tokio::pin!(stream);
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::select! {
                    _ = observed.notified() => {},
                    result = &mut stream => panic!("fixture must still be streaming at Stop: {result:?}"),
                }
            }).await.expect("fixture must deliver an acknowledged output before Stop");
        } // Dropping the live stream models Stop after the observed event.

        let saved = session::read(&session::document_path(scope))
            .unwrap()
            .unwrap();
        assert!(!saved.in_flight && !saved.uncertain);
        assert_eq!(
            saved.head.as_deref(),
            Some("interaction-parent-transport-683")
        );
        assert_eq!(saved.cleanup, ["interaction-stop-transport-683"]);
    }

    #[test]
    fn ut_pap_567_file_result_batch_does_not_interpose_user_input() {
        // CONFORMANCE: REQ-PAP-024 / UT-PAP-567
        // COUNTEREXAMPLE: function_result, user_input, function_result is sent.
        let file = |id: &str, bytes: Vec<u8>| ToolMessage::FileResult {
            call_id: id.into(),
            name: "upload_file".into(),
            content: "approved".into(),
            file: super::super::FileInput {
                name: format!("{id}.png"),
                mime_type: "image/png".into(),
                bytes: std::sync::Arc::new(bytes),
                page_range: None,
            },
        };
        let ordinary = |id: &str| ToolMessage::ToolResult {
            call_id: id.into(),
            name: "get_outline".into(),
            content: "outline".into(),
        };
        let call = |id: &str, name: &str| ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: json!({}),
            meta: None,
        };
        let (_, steps) = build_input(&[
            ToolMessage::AssistantToolCalls(vec![
                call("file-1", "upload_file"),
                call("read-1", "get_outline"),
            ]),
            file("file-1", vec![1, 2, 3]),
            ordinary("read-1"),
        ]);
        let types: Vec<_> = steps
            .iter()
            .map(|step| step["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            types,
            [
                "function_call",
                "function_call",
                "function_result",
                "function_result",
                "user_input"
            ],
            "media follows the complete result batch"
        );
        assert_eq!(steps[2]["call_id"], "file-1");
        assert_eq!(steps[2]["name"], "upload_file");
        assert_eq!(steps[2]["result"], "approved");
        assert_eq!(steps[3]["call_id"], "read-1");
        assert_eq!(steps[3]["name"], "get_outline");
        assert_eq!(steps[3]["result"], "outline");
        assert_eq!(steps[4]["type"], "user_input");
        assert_eq!(steps[4]["content"][0]["type"], "image");
        assert_eq!(steps[4]["content"][0]["mime_type"], "image/png");
        assert_eq!(
            steps[4]["content"][0]["data"],
            base64::engine::general_purpose::STANDARD.encode([1, 2, 3])
        );

        let call_then_user = build_input(&[
            ToolMessage::AssistantToolCalls(vec![call("c1", "get_outline")]),
            ToolMessage::User("between".into()),
            ordinary("c1"),
        ])
        .1;
        let between = validate_function_io(&call_then_user, &[], false);
        assert!(
            between
                .unwrap_err()
                .to_string()
                .contains("function response turn must follow"),
            "call → user_input → result is refused"
        );
        let two_calls = [
            json!({"type":"function_call","id":"a","name":"get_outline","arguments":{}}),
            json!({"type":"function_call","id":"b","name":"get_outline","arguments":{}}),
            json!({"type":"function_result","call_id":"a","name":"get_outline","result":"one"}),
        ];
        let incomplete = validate_function_io(&two_calls, &[], false)
            .unwrap_err()
            .to_string();
        assert!(
            incomplete.contains("unmatched function calls")
                || incomplete.contains("do not cover every outstanding"),
            "two calls and one result on reconstruction are refused: {incomplete}"
        );

        let (_, reversed) = build_input(&[
            ToolMessage::AssistantToolCalls(vec![
                call("read-1", "get_outline"),
                call("file-1", "upload_file"),
            ]),
            ordinary("read-1"),
            file("file-1", vec![9]),
        ]);
        assert_eq!(reversed[2]["type"], "function_result");
        assert_eq!(reversed[3]["type"], "function_result");
        assert_eq!(reversed[4]["type"], "user_input");

        let (_, two_files) = build_input(&[file("file-a", vec![1]), file("file-b", vec![2])]);
        assert_eq!(two_files[0]["type"], "function_result");
        assert_eq!(two_files[1]["type"], "function_result");
        assert_eq!(two_files[2]["type"], "user_input");
        assert_eq!(two_files[3]["type"], "user_input");

        let same_name = [call("call-a", "get_outline"), call("call-b", "get_outline")];
        validate_function_io(
            &build_input(&[
                ToolMessage::AssistantToolCalls(same_name.to_vec()),
                ordinary("call-a"),
                ToolMessage::ToolResult {
                    call_id: "call-b".into(),
                    name: "get_outline".into(),
                    content: "second".into(),
                },
            ])
            .1,
            &[],
            false,
        )
        .unwrap();
        let orphan = validate_function_io(&build_input(&[ordinary("missing")]).1, &[], false);
        assert!(
            orphan
                .unwrap_err()
                .to_string()
                .contains("no matching function call"),
            "orphan results are refused"
        );
    }

    #[tokio::test]
    async fn ut_pap_567_http_400_ordering_abandons_failed_branch() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: the next user message resubmits the invalid
        // function-result predecessor.
        use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Clone, Default)]
        struct Seen {
            count: Arc<AtomicUsize>,
            bodies: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        }
        let seen = Seen::default();
        let observed = seen.clone();
        async fn interactions(
            State(seen): State<Seen>,
            Json(body): Json<serde_json::Value>,
        ) -> axum::response::Response {
            seen.bodies.lock().unwrap().push(body.clone());
            let n = seen.count.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let frames = [
                    json!({"event_type":"interaction.created","interaction":{"id":"interaction-calls","status":"in_progress"}}),
                    json!({"index":0,"step":{"id":"call-outline","type":"function_call","name":"get_outline","arguments":{}},"event_type":"step.start"}),
                    json!({"index":0,"event_type":"step.stop"}),
                    json!({"event_type":"interaction.completed","interaction":{"id":"interaction-calls","status":"completed","usage":{}}}),
                ];
                let mut sse = String::new();
                for frame in frames {
                    sse.push_str(&format!("data: {frame}\n\n"));
                }
                sse.push_str("data: [DONE]\n\n");
                return axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap();
            }
            if n == 1 {
                assert_eq!(body["previous_interaction_id"], "interaction-calls");
                return axum::response::Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        json!({"error":{"message":"Please ensure that function response turn comes immediately after a function call turn. Got function response with name 'get_outline'."}}).to_string(),
                    ))
                    .unwrap();
            }
            let id = format!("interaction-recovered-{n}");
            let frames = [
                json!({"event_type":"interaction.created","interaction":{"id":id,"status":"in_progress"}}),
                json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                json!({"index":0,"delta":{"text":"Recovered.","type":"text"},"event_type":"step.delta"}),
                json!({"index":0,"event_type":"step.stop"}),
                json!({"event_type":"interaction.completed","interaction":{"id":id,"status":"completed","usage":{}}}),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions", post(interactions))
            .with_state(observed);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-400",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 1)
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        let sink = |_: &str| {};
        let calls = bound
            .chat_tools_stream(
                vec![ToolMessage::User("outline".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .unwrap();
        let ToolChatResponse::Calls(calls) = calls.response else {
            panic!("expected calls");
        };
        let recovered = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::User("outline".into()),
                    ToolMessage::AssistantToolCalls(calls),
                    ToolMessage::ToolResult {
                        call_id: "call-outline".into(),
                        name: "get_outline".into(),
                        content: "[]".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("protocol-invalid 400 reconstructs once");
        assert!(matches!(
            recovered.response,
            ToolChatResponse::Message(ref text) if text == "Recovered."
        ));
        let saved = session.snapshot();
        assert!(
            saved.cleanup.iter().any(|id| id == "interaction-calls"),
            "failed branch cleanup {:?}",
            saved.cleanup
        );
        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(bodies[1]["previous_interaction_id"], "interaction-calls");
        assert!(
            bodies[2].get("previous_interaction_id").is_none(),
            "retry reconstructs without the failed predecessor"
        );
        let retry_types: Vec<_> = bodies[2]["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| step["type"].as_str().unwrap())
            .collect();
        assert!(
            retry_types.contains(&"function_call") && retry_types.contains(&"function_result"),
            "signed calls precede results on rebuild {retry_types:?}"
        );
        let rebound = Arc::new(
            session::Session::bind(&owner, scope, &[ToolMessage::User("outline".into())]).unwrap(),
        );
        let mut bound = owner.clone_client();
        bound.session = Some(rebound);
        let next = bound
            .chat_tools_stream(
                vec![ToolMessage::User("Ok, please try again".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("next user message succeeds after rebind");
        assert!(matches!(
            next.response,
            ToolChatResponse::Message(ref text) if text == "Recovered."
        ));
    }

    #[tokio::test]
    async fn ut_pap_567_sse_error_after_created_is_cleanup_owned() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: an SSE error after interaction.created marks
        // ownership uncertain or preserves the failed branch as head.
        use axum::{routing::post, Router};

        async fn sse_error() -> axum::response::Response {
            let frames = [
                json!({"event_type":"interaction.created","interaction":{"id":"interaction-sse-child","status":"in_progress"}}),
                json!({"event_type":"error","error":{"message":"Please ensure that function response turn comes immediately after a function call turn. Got function response with name 'get_outline'."}}),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route("/v1beta/interactions", post(sse_error));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-sse",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 1)
            .unwrap();
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls".into(),
                2,
                &[ToolCall {
                    id: "call-outline".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: None,
                }],
            )
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        let sink = |_: &str| {};
        let error = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::AssistantToolCalls(vec![ToolCall {
                        id: "call-outline".into(),
                        name: "get_outline".into(),
                        arguments: json!({}),
                        meta: Some(json!({"steps":[{
                            "type":"function_call",
                            "id":"call-outline",
                            "name":"get_outline",
                            "arguments":{},
                            "signature":"sig-outline"
                        }]})),
                    }]),
                    ToolMessage::ToolResult {
                        call_id: "call-outline".into(),
                        name: "get_outline".into(),
                        content: "[]".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("sse protocol error");
        assert!(
            error.to_string().contains("function response turn"),
            "{error}"
        );
        let saved = session.snapshot();
        assert!(!saved.uncertain, "known created id is not uncertain");
        assert!(!saved.in_flight, "in_flight");
        assert_eq!(
            saved.completed_head.as_deref(),
            Some("interaction-complete")
        );
        assert!(
            saved.cleanup.iter().any(|id| id == "interaction-sse-child"),
            "created id is cleanup debt {:?}",
            saved.cleanup
        );
        assert_eq!(
            session
                .plan(&[ToolMessage::User("continue".into())])
                .previous
                .as_deref(),
            Some("interaction-complete")
        );
    }

    #[tokio::test]
    async fn ut_pap_567_missing_head_rebuilds_signed_calls() {
        // CONFORMANCE: REQ-PAP-024 / UT-PAP-567
        // COUNTEREXAMPLE: expire_head reconstruction omits the signed calls
        // and resubmits orphan function results.
        use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Seen {
            bodies: Arc<Mutex<Vec<serde_json::Value>>>,
        }

        async fn interactions(
            State(seen): State<Seen>,
            Json(body): Json<serde_json::Value>,
        ) -> axum::response::Response {
            let mut bodies = seen.bodies.lock().unwrap();
            bodies.push(body.clone());
            if body.get("previous_interaction_id").is_some() && bodies.len() == 1 {
                return axum::response::Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        json!({"error":{"message":"interaction expired"}}).to_string(),
                    ))
                    .unwrap();
            }
            let frames = [
                json!({"event_type":"interaction.created","interaction":{"id":"interaction-rebuilt","status":"in_progress"}}),
                json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                json!({"index":0,"delta":{"text":"Rebuilt.","type":"text"},"event_type":"step.delta"}),
                json!({"index":0,"event_type":"step.stop"}),
                json!({"event_type":"interaction.completed","interaction":{"id":"interaction-rebuilt","status":"completed","usage":{}}}),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }

        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions", post(interactions))
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-404",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-missing".into(),
                1,
                &[ToolCall {
                    id: "call-outline".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: Some(json!({"steps":[{
                        "type":"function_call",
                        "id":"call-outline",
                        "name":"get_outline",
                        "arguments":{},
                        "signature":"sig-outline"
                    }]})),
                }],
            )
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(session);
        let sink = |_: &str| {};
        let recovered = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::AssistantToolCalls(vec![ToolCall {
                        id: "call-outline".into(),
                        name: "get_outline".into(),
                        arguments: json!({}),
                        meta: Some(json!({"steps":[{
                            "type":"function_call",
                            "id":"call-outline",
                            "name":"get_outline",
                            "arguments":{},
                            "signature":"sig-outline"
                        }]})),
                    }]),
                    ToolMessage::ToolResult {
                        call_id: "call-outline".into(),
                        name: "get_outline".into(),
                        content: "[]".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("404 reconstructs once");
        assert!(matches!(
            recovered.response,
            ToolChatResponse::Message(ref text) if text == "Rebuilt."
        ));
        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2, "one 404 then one rebuild");
        assert!(bodies[0].get("previous_interaction_id").is_some());
        assert!(bodies[1].get("previous_interaction_id").is_none());
        let rebuilt = bodies[1]["input"].as_array().unwrap();
        assert_eq!(rebuilt[0]["type"], "function_call");
        assert_eq!(rebuilt[0]["signature"], "sig-outline");
        assert_eq!(rebuilt[1]["type"], "function_result");
        assert_eq!(rebuilt[1]["call_id"], "call-outline");
    }

    #[tokio::test]
    async fn ut_pap_567_first_turn_read_element_results_follow_the_call_turn() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // Defensive coverage: a leaked user turn must not be serialized before
        // a pending read_element result. The 2026-09-08 Dev log's rejected
        // requests were function_result-only; this fixture is not that cause.
        use axum::{extract::State, routing::post, Json, Router};
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Seen {
            bodies: Arc<Mutex<Vec<serde_json::Value>>>,
        }

        async fn interactions(
            State(seen): State<Seen>,
            Json(body): Json<serde_json::Value>,
        ) -> axum::response::Response {
            let mut bodies = seen.bodies.lock().unwrap();
            bodies.push(body.clone());
            let n = bodies.len();
            let (id, frames) = if n == 1 {
                let id = "interaction-read-calls";
                (
                    id,
                    vec![
                        json!({"event_type":"interaction.created","interaction":{"id":id,"status":"in_progress"}}),
                        json!({"index":0,"step":{"id":"call-read","type":"function_call","name":"read_element","arguments":{"id":"p1"}},"event_type":"step.start"}),
                        json!({"index":0,"event_type":"step.stop"}),
                        json!({"event_type":"interaction.completed","interaction":{"id":id,"status":"completed","usage":{}}}),
                    ],
                )
            } else {
                let id = "interaction-read-done";
                (
                    id,
                    vec![
                        json!({"event_type":"interaction.created","interaction":{"id":id,"status":"in_progress"}}),
                        json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                        json!({"index":0,"delta":{"text":"Pop art applied.","type":"text"},"event_type":"step.delta"}),
                        json!({"index":0,"event_type":"step.stop"}),
                        json!({"event_type":"interaction.completed","interaction":{"id":id,"status":"completed","usage":{}}}),
                    ],
                )
            };
            let _ = id;
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            sse.push_str("data: [DONE]\n\n");
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }

        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions", post(interactions))
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-pop-art",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        let sink = |_: &str| {};
        let opening = vec![
            ToolMessage::System("tools only".into()),
            ToolMessage::User("Turn this into really cool pop art".into()),
        ];
        let calls = bound
            .chat_tools_stream(opening.clone(), &[], ToolStreamSinks::output_only(&sink))
            .await
            .unwrap();
        let ToolChatResponse::Calls(calls) = calls.response else {
            panic!("expected read_element calls");
        };
        assert_eq!(calls[0].name, "read_element");
        let mut follow = opening;
        follow.push(ToolMessage::AssistantToolCalls(calls));
        follow.push(ToolMessage::User("leaked".into()));
        follow.push(ToolMessage::ToolResult {
            call_id: "call-read".into(),
            name: "read_element".into(),
            content: "<p>canvas</p>".into(),
        });
        let done = bound
            .chat_tools_stream(follow, &[], ToolStreamSinks::output_only(&sink))
            .await
            .expect("read_element result submission must succeed");
        assert!(matches!(
            done.response,
            ToolChatResponse::Message(ref text) if text == "Pop art applied."
        ));
        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2, "{bodies:?}");
        assert_eq!(
            bodies[1]["previous_interaction_id"],
            "interaction-read-calls"
        );
        assert_eq!(
            bodies[1]["system_instruction"], "tools only",
            "continuation re-specifies the system instruction"
        );
        let input = bodies[1]["input"].as_array().unwrap();
        assert_eq!(
            input.len(),
            1,
            "no user_input may precede the result: {input:?}"
        );
        assert_eq!(input[0]["type"], "function_result");
        assert_eq!(input[0]["name"], "read_element");
        assert_eq!(input[0]["call_id"], "call-read");
    }

    #[test]
    fn ut_pap_567_sequential_call_result_pairs_are_valid() {
        // CONFORMANCE: REQ-PAP-024 / UT-PAP-567
        // COUNTEREXAMPLE: sequential complete pairs are refused as if they were
        // an incomplete parallel batch.
        let steps = [
            json!({"type":"user_input","content":[{"type":"text","text":"go"}]}),
            json!({"type":"thought","signature":"sig"}),
            json!({"type":"function_call","id":"a","name":"get_outline","arguments":{}}),
            json!({"type":"function_result","call_id":"a","name":"get_outline","result":"one"}),
            json!({"type":"thought","signature":"sig-2"}),
            json!({"type":"function_call","id":"b","name":"read_element","arguments":{}}),
            json!({"type":"function_result","call_id":"b","name":"read_element","result":"two"}),
        ];
        validate_function_io(&steps, &[], false).expect("sequential complete pairs");
    }

    #[test]
    fn ut_pap_567_retained_session_skips_elision() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: elision shifts covered so the newest result is omitted.
        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-elide",
        };
        let owner = GeminiClient::new(
            "https://gemini.example".into(),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls".into(),
                2,
                &[ToolCall {
                    id: "newest".into(),
                    name: "read_element".into(),
                    arguments: json!({}),
                    meta: None,
                }],
            )
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        assert!(
            bound.retains_document_context(),
            "bound Gemini skips max_request_chars elision"
        );
        let messages = vec![
            ToolMessage::User("start".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "old".into(),
                name: "get_outline".into(),
                arguments: json!({}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "old".into(),
                name: "get_outline".into(),
                content: "huge-outline-payload-to-exceed-a-tiny-elision-budget".into(),
            },
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "newest".into(),
                name: "read_element".into(),
                arguments: json!({}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "newest".into(),
                name: "read_element".into(),
                content: "keep-me".into(),
            },
        ];
        assert!(
            bound.retains_document_context(),
            "nonzero max_request_chars must not elide a retained Gemini session"
        );
        let plan = session.plan(&messages);
        assert!(
            plan.messages.iter().any(|message| matches!(
                message,
                ToolMessage::ToolResult { call_id, content, .. }
                    if call_id == "newest" && content == "keep-me"
            )),
            "newest result remains planned: {:?}",
            plan.messages
        );
    }

    fn protocol_sse(id: &str, text: &str) -> String {
        let frames = [
            json!({"event_type":"interaction.created","interaction":{"id":id,"status":"in_progress"}}),
            json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
            json!({"index":0,"delta":{"text":text,"type":"text"},"event_type":"step.delta"}),
            json!({"index":0,"event_type":"step.stop"}),
            json!({"event_type":"interaction.completed","interaction":{"id":id,"status":"completed","usage":{}}}),
        ];
        let mut sse = String::new();
        for frame in frames {
            sse.push_str(&format!("data: {frame}\n\n"));
        }
        sse.push_str("data: [DONE]\n\n");
        sse
    }

    fn protocol_calls_sse(id: &str, call_id: &str, name: &str) -> String {
        let frames = [
            json!({"event_type":"interaction.created","interaction":{"id":id,"status":"in_progress"}}),
            json!({"index":0,"step":{"id":call_id,"type":"function_call","name":name,"arguments":{}},"event_type":"step.start"}),
            json!({"index":0,"event_type":"step.stop"}),
            json!({"event_type":"interaction.completed","interaction":{"id":id,"status":"completed","usage":{}}}),
        ];
        let mut sse = String::new();
        for frame in frames {
            sse.push_str(&format!("data: {frame}\n\n"));
        }
        sse.push_str("data: [DONE]\n\n");
        sse
    }

    fn ordering_error_json() -> String {
        json!({"error":{"message":"Please ensure that function response turn comes immediately after a function call turn. Got function response with name 'read_element'."}}).to_string()
    }

    #[tokio::test]
    async fn ut_pap_567_http_410_rebuilds_signed_calls() {
        // CONFORMANCE: REQ-PAP-024 / UT-PAP-567
        // COUNTEREXAMPLE: HTTP 410 omits signed calls on reconstruction.
        use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Seen {
            bodies: Arc<Mutex<Vec<serde_json::Value>>>,
        }
        async fn interactions(
            State(seen): State<Seen>,
            Json(body): Json<serde_json::Value>,
        ) -> axum::response::Response {
            let mut bodies = seen.bodies.lock().unwrap();
            bodies.push(body.clone());
            if body.get("previous_interaction_id").is_some() && bodies.len() == 1 {
                return axum::response::Response::builder()
                    .status(StatusCode::GONE)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        json!({"error":{"message":"interaction gone"}}).to_string(),
                    ))
                    .unwrap();
            }
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(protocol_sse(
                    "interaction-410-rebuilt",
                    "Rebuilt from 410.",
                )))
                .unwrap()
        }
        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions", post(interactions))
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-410",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-gone".into(),
                1,
                &[ToolCall {
                    id: "call-outline".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: Some(json!({"steps":[{
                        "type":"function_call",
                        "id":"call-outline",
                        "name":"get_outline",
                        "arguments":{},
                        "signature":"sig-outline"
                    }]})),
                }],
            )
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(session);
        let sink = |_: &str| {};
        let recovered = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::AssistantToolCalls(vec![ToolCall {
                        id: "call-outline".into(),
                        name: "get_outline".into(),
                        arguments: json!({}),
                        meta: Some(json!({"steps":[{
                            "type":"function_call",
                            "id":"call-outline",
                            "name":"get_outline",
                            "arguments":{},
                            "signature":"sig-outline"
                        }]})),
                    }]),
                    ToolMessage::ToolResult {
                        call_id: "call-outline".into(),
                        name: "get_outline".into(),
                        content: "[]".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("410 reconstructs once");
        assert!(matches!(
            recovered.response,
            ToolChatResponse::Message(ref text) if text == "Rebuilt from 410."
        ));
        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2, "one 410 then one rebuild");
        assert!(bodies[1].get("previous_interaction_id").is_none());
        assert_eq!(bodies[1]["input"][0]["type"], "function_call");
        assert_eq!(bodies[1]["input"][0]["signature"], "sig-outline");
    }

    #[tokio::test]
    async fn ut_pap_567_generic_http_400_does_not_retry() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: a generic 400/auth error is automatically retried.
        use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Clone, Default)]
        struct Seen {
            count: Arc<AtomicUsize>,
        }
        async fn interactions(
            State(seen): State<Seen>,
            Json(_body): Json<serde_json::Value>,
        ) -> axum::response::Response {
            seen.count.fetch_add(1, Ordering::SeqCst);
            axum::response::Response::builder()
                .status(StatusCode::BAD_REQUEST)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    json!({"error":{"message":"API key not valid. Please pass a valid API key."}})
                        .to_string(),
                ))
                .unwrap()
        }
        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions", post(interactions))
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-auth",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        let mut bound = owner.clone_client();
        bound.session = Some(session);
        let sink = |_: &str| {};
        let error = bound
            .chat_tools_stream(
                vec![ToolMessage::User("hello".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("generic 400");
        assert!(error.to_string().contains("API key not valid"), "{error}");
        assert_eq!(seen.count.load(Ordering::SeqCst), 1, "no automatic retry");
    }

    #[tokio::test]
    async fn ut_pap_567_sse_error_without_created_is_not_head() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: an SSE error without interaction.created preserves
        // the failed branch as head or retries after output.
        use axum::{routing::post, Router};

        async fn sse_error() -> axum::response::Response {
            let frame = json!({"event_type":"error","error":{"message":"Please ensure that function response turn comes immediately after a function call turn. Got function response with name 'get_outline'."}});
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(format!("data: {frame}\n\n")))
                .unwrap()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route("/v1beta/interactions", post(sse_error));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-sse-nocreated",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 1)
            .unwrap();
        session
            .begin()
            .unwrap()
            .pending_tools(
                "interaction-calls".into(),
                2,
                &[ToolCall {
                    id: "call-outline".into(),
                    name: "get_outline".into(),
                    arguments: json!({}),
                    meta: None,
                }],
            )
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        let sink = |_: &str| {};
        let _ = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::AssistantToolCalls(vec![ToolCall {
                        id: "call-outline".into(),
                        name: "get_outline".into(),
                        arguments: json!({}),
                        meta: Some(json!({"steps":[{
                            "type":"function_call",
                            "id":"call-outline",
                            "name":"get_outline",
                            "arguments":{},
                            "signature":"sig-outline"
                        }]})),
                    }]),
                    ToolMessage::ToolResult {
                        call_id: "call-outline".into(),
                        name: "get_outline".into(),
                        content: "[]".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("sse protocol error without created");
        let saved = session.snapshot();
        assert!(!saved.uncertain);
        assert_eq!(
            saved.completed_head.as_deref(),
            Some("interaction-complete")
        );
        assert_ne!(saved.head.as_deref(), Some("interaction-calls"));
    }

    #[tokio::test]
    async fn ut_pap_567_sse_partial_output_is_not_retried_or_duplicated() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: partial sink output is retried and duplicated.
        use axum::{routing::post, Router};
        use std::sync::{Arc, Mutex};

        async fn partial_then_error() -> axum::response::Response {
            let frames = [
                json!({"event_type":"interaction.created","interaction":{"id":"interaction-partial","status":"in_progress"}}),
                json!({"index":0,"step":{"type":"model_output"},"event_type":"step.start"}),
                json!({"index":0,"delta":{"text":"Hello","type":"text"},"event_type":"step.delta"}),
                json!({"event_type":"error","error":{"message":"Please ensure that function response turn comes immediately after a function call turn. Got function response with name 'get_outline'."}}),
            ];
            let mut sse = String::new();
            for frame in frames {
                sse.push_str(&format!("data: {frame}\n\n"));
            }
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(sse))
                .unwrap()
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().route("/v1beta/interactions", post(partial_then_error));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-sse-partial",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        session
            .begin()
            .unwrap()
            .completed("interaction-complete".into(), 1)
            .unwrap();
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        let chunks = Arc::new(Mutex::new(Vec::new()));
        let sink_chunks = Arc::clone(&chunks);
        let sink = move |text: &str| sink_chunks.lock().unwrap().push(text.to_string());
        let error = bound
            .chat_tools_stream(
                vec![ToolMessage::User("hello".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err("partial output then protocol error");
        assert!(
            error.to_string().contains("function response turn"),
            "{error}"
        );
        assert_eq!(
            chunks.lock().unwrap().as_slice(),
            ["Hello"],
            "partial output is emitted once"
        );
        let saved = session.snapshot();
        assert!(
            !saved.protocol_retry_used,
            "output forbids automatic protocol retry"
        );
        assert_eq!(
            session
                .plan(&[ToolMessage::User("continue".into())])
                .previous,
            None,
            "the failed completed-head predecessor is not reused"
        );
    }

    #[tokio::test]
    async fn ut_pap_567_repeated_protocol_invalid_does_not_retry_indefinitely() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-567
        // COUNTEREXAMPLE: a second ordering error is hidden by unbounded retries,
        // or the next instruction reuses a failed predecessor.
        use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct Seen {
            bodies: Arc<Mutex<Vec<serde_json::Value>>>,
        }
        async fn interactions(
            State(seen): State<Seen>,
            Json(body): Json<serde_json::Value>,
        ) -> axum::response::Response {
            let mut bodies = seen.bodies.lock().unwrap();
            bodies.push(body.clone());
            let n = bodies.len();
            if n == 1 {
                return axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(protocol_calls_sse(
                        "interaction-calls-1",
                        "call-read-1",
                        "read_element",
                    )))
                    .unwrap();
            }
            let has_result = body["input"]
                .as_array()
                .is_some_and(|steps| steps.iter().any(|step| step["type"] == "function_result"));
            let has_previous = body.get("previous_interaction_id").is_some();
            if has_result && has_previous {
                return axum::response::Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(ordering_error_json()))
                    .unwrap();
            }
            if has_result && n == 3 {
                return axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(protocol_calls_sse(
                        "interaction-calls-2",
                        "call-read-2",
                        "read_element",
                    )))
                    .unwrap();
            }
            let id = if has_result {
                "interaction-done"
            } else {
                "interaction-next"
            };
            let text = if has_result {
                "Pop art applied."
            } else {
                "Next instruction succeeded."
            };
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(protocol_sse(id, text)))
                .unwrap()
        }
        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1beta/interactions", post(interactions))
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: root.path(),
            document_id: "document-repeated",
        };
        let owner = GeminiClient::new(
            format!("http://{address}"),
            "gemini-4.8-flash".into(),
            "key-809".into(),
            false,
            None,
        )
        .with_chaining(true);
        let session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
        let mut bound = owner.clone_client();
        bound.session = Some(Arc::clone(&session));
        let sink = |_: &str| {};
        let calls = bound
            .chat_tools_stream(
                vec![ToolMessage::User("Turn this into pop art".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .unwrap();
        let ToolChatResponse::Calls(first_calls) = calls.response else {
            panic!("expected calls");
        };
        let signed = ToolMessage::AssistantToolCalls(first_calls);
        let first_result = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::User("Turn this into pop art".into()),
                    signed.clone(),
                    ToolMessage::ToolResult {
                        call_id: "call-read-1".into(),
                        name: "read_element".into(),
                        content: "<p>one</p>".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("first protocol-invalid reconstructs");
        let ToolChatResponse::Calls(second_calls) = first_result.response else {
            panic!(
                "expected reconstructed calls, got {:?}",
                first_result.response
            );
        };
        let done = bound
            .chat_tools_stream(
                vec![
                    ToolMessage::User("Turn this into pop art".into()),
                    signed,
                    ToolMessage::ToolResult {
                        call_id: "call-read-1".into(),
                        name: "read_element".into(),
                        content: "<p>one</p>".into(),
                    },
                    ToolMessage::AssistantToolCalls(second_calls),
                    ToolMessage::ToolResult {
                        call_id: "call-read-2".into(),
                        name: "read_element".into(),
                        content: "<p>two</p>".into(),
                    },
                ],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("later reconstruct completes the answer");
        assert!(matches!(
            done.response,
            ToolChatResponse::Message(ref text) if text == "Pop art applied."
        ));
        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(
            bodies.len(),
            4,
            "open, rejected result, reconstruct calls, reconstruct answer: {bodies:?}"
        );
        assert!(bodies[0].get("previous_interaction_id").is_none());
        assert_eq!(bodies[1]["previous_interaction_id"], "interaction-calls-1");
        assert!(bodies[2].get("previous_interaction_id").is_none());
        assert!(bodies[3].get("previous_interaction_id").is_none());
        let reconstruct_calls = bodies[2]["input"].as_array().unwrap();
        assert!(
            reconstruct_calls.iter().any(|step| {
                step["type"] == "user_input"
                    && step["content"][0]["text"] == "Turn this into pop art"
            }),
            "first reconstruct keeps the instruction: {reconstruct_calls:?}"
        );
        assert!(
            reconstruct_calls
                .iter()
                .any(|step| step["type"] == "function_call" && step["id"] == "call-read-1"),
            "first reconstruct keeps the signed call: {reconstruct_calls:?}"
        );
        assert!(
            reconstruct_calls
                .iter()
                .any(|step| step["type"] == "function_result" && step["result"] == "<p>one</p>"),
            "first reconstruct keeps the prior result: {reconstruct_calls:?}"
        );
        let reconstruct_done = bodies[3]["input"].as_array().unwrap();
        assert!(
            reconstruct_done.iter().any(|step| {
                step["type"] == "user_input"
                    && step["content"][0]["text"] == "Turn this into pop art"
            }),
            "later reconstruct keeps the instruction: {reconstruct_done:?}"
        );
        assert!(
            reconstruct_done
                .iter()
                .any(|step| step["type"] == "function_result" && step["result"] == "<p>one</p>"),
            "later reconstruct keeps prior result content: {reconstruct_done:?}"
        );
        assert!(
            reconstruct_done
                .iter()
                .any(|step| step["type"] == "function_result" && step["result"] == "<p>two</p>"),
            "later reconstruct keeps the newest result: {reconstruct_done:?}"
        );
        let rebound = Arc::new(
            session::Session::bind(
                &owner,
                scope,
                &[
                    ToolMessage::User("Turn this into pop art".into()),
                    ToolMessage::Assistant("Pop art applied.".into()),
                ],
            )
            .unwrap(),
        );
        let mut bound = owner.clone_client();
        bound.session = Some(rebound);
        let next = bound
            .chat_tools_stream(
                vec![ToolMessage::User("Please continue".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect("next user message succeeds after rebind");
        assert!(matches!(
            next.response,
            ToolChatResponse::Message(ref text) if text == "Next instruction succeeded."
        ));
        let bodies = seen.bodies.lock().unwrap().clone();
        assert_eq!(
            bodies.len(),
            5,
            "rebind adds one request, not unbounded retries"
        );
        assert!(
            bodies[4].get("previous_interaction_id").is_none()
                || bodies[4]["previous_interaction_id"] != "interaction-calls-1",
            "next instruction does not reuse the failed predecessor: {}",
            bodies[4]
        );
        assert!(
            bodies[4]["input"]
                .as_array()
                .is_some_and(|steps| steps.iter().any(|step| {
                    step["type"] == "user_input" && step["content"][0]["text"] == "Please continue"
                })),
            "next instruction is a new user turn: {}",
            bodies[4]
        );
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_gemini_accepts_all_mcp_schema_envelopes() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: dictionary/composition schemas reach Gemini unchanged,
    // producing a required-field error before a requested read can execute.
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
    let body = request_body(
        "gemini-test",
        &[ToolMessage::User("Read only".into())],
        &specs,
        false,
        None,
    );
    assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
    for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
        assert_eq!(wire["type"], "function");
        assert_eq!(wire["name"], spec.name);
        assert_eq!(wire["description"], spec.description);
        assert_eq!(wire["parameters"], spec.parameters);
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_gemini_mcp_large_catalogue_and_call_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: the complete catalogue loses a sibling tool or the
    // interaction call parser changes the nested encoded argument string.
    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    for count in [7, 128] {
        let specs = mcp_test_catalogue(count);
        let body = request_body(
            "configured-model",
            &[ToolMessage::User("Read only".into())],
            &specs,
            false,
            None,
        );
        assert_eq!(body["tools"].as_array().unwrap().len(), specs.len());
        for (wire, spec) in body["tools"].as_array().unwrap().iter().zip(&specs) {
            assert_eq!(wire["name"], spec.name);
            assert_eq!(wire["parameters"], spec.parameters);
            assert_eq!(wire["description"], spec.description);
        }
        assert_mcp_test_call(parse_interaction_response(&json!({"status":"completed","steps":[{"type":"function_call","id":"call_mcp","name":"mcp__fixture__tool_0","arguments":mcp_test_envelope()}]})).unwrap());
    }
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_027_gemini_requires_action_stream_recovers_and_reports_step_types() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-020
    // COUNTEREXAMPLE: stream_step ignores interaction.completed.steps or skips
    // the GET /v1beta/interactions/{id} fallback on status: requires_action,
    // or non-incomplete unusable-step errors omit the received step types.
    use axum::{
        extract::{Path as AxumPath, State},
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    // 1. interaction.completed carries steps with echoed input + function_call -> no GET needed.
    #[derive(Clone, Default)]
    struct TerminalStepsState {
        gets: Arc<AtomicUsize>,
        deletes: Arc<Mutex<Vec<String>>>,
    }
    let state1 = TerminalStepsState::default();
    let app1 = Router::new()
        .route(
            "/v1beta/interactions",
            post(|| async {
                let frames = [
                    json!({"event_type":"interaction.created","interaction":{"id":"bg-term-1"}}),
                    json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":"t-sig"}}),
                    json!({"event_type":"step.stop","index":0}),
                    json!({
                        "event_type":"interaction.completed",
                        "interaction":{
                            "id":"bg-term-1",
                            "status":"requires_action",
                            "steps":[
                                {"type":"user_input","content":[{"type":"text","text":"hi"}]},
                                {"type":"thought","signature":"t-sig"},
                                {"type":"function_call","id":"call-term","name":"get_outline","arguments":{},"signature":"f-sig"}
                            ],
                            "usage":{"total_input_tokens":10,"total_output_tokens":5,"total_tokens":15}
                        }
                    }),
                ];
                let mut sse = String::new();
                for f in frames {
                    sse.push_str(&format!("data: {f}\n\n"));
                }
                sse.push_str("data: [DONE]\n\n");
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }),
        )
        .route(
            "/v1beta/interactions/{id}",
            get(|State(st): State<TerminalStepsState>| async move {
                st.gets.fetch_add(1, Ordering::SeqCst);
                StatusCode::NOT_FOUND
            })
            .delete(|State(st): State<TerminalStepsState>, AxumPath(id): AxumPath<String>| async move {
                st.deletes.lock().unwrap().push(id);
                StatusCode::NO_CONTENT
            }),
        )
        .with_state(state1.clone());
    let listener1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let srv1 = tokio::spawn(async move { axum::serve(listener1, app1).await.unwrap() });
    let client1 = GeminiClient::new(
        format!("http://{addr1}"),
        "gemini-4-neon".into(),
        "key".into(),
        true,
        Some("high".into()),
    );
    let sink = |_: &str| {};
    let step1 = client1
        .chat_tools_stream(
            vec![ToolMessage::User("hi".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("interaction.completed steps must recover requires_action");
    srv1.abort();
    assert_eq!(state1.gets.load(Ordering::SeqCst), 0);
    let ToolChatResponse::Calls(calls1) = step1.response else {
        panic!("expected recovered calls");
    };
    assert_eq!(calls1.len(), 1);
    assert_eq!(calls1[0].id, "call-term");
    assert_eq!(calls1[0].name, "get_outline");
    let meta_steps1 = calls1[0].meta.as_ref().unwrap()["steps"]
        .as_array()
        .unwrap();
    assert_eq!(meta_steps1.len(), 2, "echoed user_input must be stripped");

    // 2. interaction.completed omits steps -> single GET recovers echoed input + normalized google_search_call + function_call.
    #[derive(Clone, Default)]
    struct PollState {
        gets: Arc<AtomicUsize>,
        deletes: Arc<Mutex<Vec<String>>>,
        polled_payload: Arc<Mutex<serde_json::Value>>,
    }
    let state2 = PollState {
        polled_payload: Arc::new(Mutex::new(json!({
            "id": "bg-poll-2",
            "status": "requires_action",
            "steps": [
                {"type":"user_input","content":[{"type":"text","text":"check"}]},
                {"type":"thought","signature":"t-2"},
                {"type":"google_search_call","id":"s-2","signature":"s-sig","arguments":{"queries":["ste"]}},
                {"type":"google_search_result","call_id":"s-2","signature":"r-sig","result":[]},
                {"type":"function_call","id":"call-poll","name":"read_element","arguments":{"id":"p1"},"signature":"f-2"}
            ],
            "usage": {"total_input_tokens":20,"total_output_tokens":7,"total_tokens":27}
        }))),
        ..Default::default()
    };
    let app2 = Router::new()
        .route(
            "/v1beta/interactions",
            post(|| async {
                let frames = [
                    json!({"event_type":"interaction.created","interaction":{"id":"bg-poll-2"}}),
                    json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":"t-2"}}),
                    json!({"event_type":"step.stop","index":0}),
                    json!({"event_type":"interaction.completed","interaction":{"id":"bg-poll-2","status":"requires_action"}}),
                ];
                let mut sse = String::new();
                for f in frames {
                    sse.push_str(&format!("data: {f}\n\n"));
                }
                sse.push_str("data: [DONE]\n\n");
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }),
        )
        .route(
            "/v1beta/interactions/{id}",
            get(|State(st): State<PollState>, headers: HeaderMap| async move {
                assert_eq!(headers["x-goog-api-key"], "key-2");
                st.gets.fetch_add(1, Ordering::SeqCst);
                Json(st.polled_payload.lock().unwrap().clone())
            })
            .delete(|State(st): State<PollState>, AxumPath(id): AxumPath<String>| async move {
                st.deletes.lock().unwrap().push(id);
                StatusCode::NO_CONTENT
            }),
        )
        .with_state(state2.clone());
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let srv2 = tokio::spawn(async move { axum::serve(listener2, app2).await.unwrap() });
    let client2 = GeminiClient::new(
        format!("http://{addr2}"),
        "gemini-4-neon".into(),
        "key-2".into(),
        true,
        Some("high".into()),
    );
    let step2 = client2
        .chat_tools_stream(
            vec![ToolMessage::User("check".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("GET fallback must recover requires_action steps");
    assert_eq!(state2.gets.load(Ordering::SeqCst), 1);
    assert_eq!(state2.deletes.lock().unwrap().as_slice(), ["bg-poll-2"]);
    let ToolChatResponse::Calls(calls2) = step2.response else {
        panic!("expected calls from GET fallback");
    };
    assert_eq!(calls2[0].id, "call-poll");
    assert_eq!(calls2[0].name, "read_element");
    let meta_steps2 = calls2[0].meta.as_ref().unwrap()["steps"]
        .as_array()
        .unwrap();
    assert_eq!(meta_steps2.len(), 4, "echoed user_input stripped");
    assert_eq!(
        meta_steps2[1]["search_type"], "web_search",
        "polled google_search_call must be normalized for replay"
    );
    assert_eq!(step2.usage.as_ref().and_then(|u| u.total), Some(27));

    // 3. Retained session where GET also returns thought-only requires_action -> names step types + known_unusable cleanup.
    *state2.polled_payload.lock().unwrap() = json!({
        "id": "bg-poll-2",
        "status": "requires_action",
        "steps": [
            {"type":"user_input","content":[{"type":"text","text":"check"}]},
            {"type":"thought","signature":"t-only"}
        ]
    });
    state2.gets.store(0, Ordering::SeqCst);
    state2.deletes.lock().unwrap().clear();
    let root = tempfile::tempdir().unwrap();
    let scope = crate::llm::ConversationScope {
        profile_dir: root.path(),
        document_id: "doc-2199",
    };
    let owner = GeminiClient::new(
        format!("http://{addr2}"),
        "gemini-4-neon".into(),
        "key-2".into(),
        true,
        Some("high".into()),
    )
    .with_chaining(true);
    let bound_session = Arc::new(session::Session::bind(&owner, scope, &[]).unwrap());
    let mut bound = owner.clone_client();
    bound.session = Some(bound_session);
    let err = bound
        .chat_tools_stream(
            vec![ToolMessage::User("check".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect_err("thought-only requires_action after GET must fail clearly");
    assert_eq!(state2.gets.load(Ordering::SeqCst), 1);
    let msg = err.to_string();
    assert!(
        msg.contains("status: requires_action") && msg.contains("steps: thought"),
        "expected step types in protocol error, got: {msg}"
    );
    let path = session::document_path(scope);
    let saved = session::read(&path).unwrap().unwrap();
    assert_eq!(saved.head, None);
    assert_eq!(saved.cleanup, ["bg-poll-2"]);
    session::resume(&owner, &path).await.unwrap();
    srv2.abort();
    assert_eq!(state2.deletes.lock().unwrap().as_slice(), ["bg-poll-2"]);

    // 4. Exact incomplete wording remains unchanged.
    let incomplete_err = parse_interaction_response(&json!({
        "status": "incomplete",
        "steps": [{"type": "thought"}]
    }))
    .unwrap_err();
    assert_eq!(
        incomplete_err.to_string(),
        "LLM protocol error: Gemini interaction has no usable steps (status: incomplete)"
    );
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_027_gemini_hydrates_missing_thought_signature_and_hardens_stream_assembler() {
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-027
    // COUNTEREXAMPLE: SSE omitting the thought step before function_call
    // (standalone or after google_search_result) skips GET hydration and
    // replays unsigned calls, or replayed step.start / empty signature delta
    // corrupts signatures.
    use axum::{
        extract::{Path as AxumPath, State},
        http::StatusCode,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct HydrationState {
        posts: Arc<Mutex<Vec<serde_json::Value>>>,
        gets: Arc<AtomicUsize>,
        events: Arc<Mutex<Vec<String>>>,
        sse_frames_by_post: Arc<Mutex<Vec<Vec<serde_json::Value>>>>,
        polled_payload: Arc<Mutex<serde_json::Value>>,
    }

    async fn interact(
        State(st): State<HydrationState>,
        Json(body): Json<serde_json::Value>,
    ) -> axum::response::Response {
        let n = {
            let mut posts = st.posts.lock().unwrap();
            posts.push(body);
            posts.len()
        };
        st.events.lock().unwrap().push(format!("POST#{n}"));
        let frames = st.sse_frames_by_post.lock().unwrap()[n - 1].clone();
        let mut sse = String::new();
        for f in frames {
            sse.push_str(&format!("data: {f}\n\n"));
        }
        sse.push_str("data: [DONE]\n\n");
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from(sse))
            .unwrap()
    }

    async fn poll(
        State(st): State<HydrationState>,
        AxumPath(id): AxumPath<String>,
    ) -> Json<serde_json::Value> {
        st.gets.fetch_add(1, Ordering::SeqCst);
        st.events.lock().unwrap().push(format!("GET:{id}"));
        Json(st.polled_payload.lock().unwrap().clone())
    }

    async fn remove(
        State(st): State<HydrationState>,
        AxumPath(id): AxumPath<String>,
    ) -> StatusCode {
        st.events.lock().unwrap().push(format!("DELETE:{id}"));
        StatusCode::NO_CONTENT
    }

    let state = HydrationState::default();
    let app = Router::new()
        .route("/v1beta/interactions", post(interact))
        .route("/v1beta/interactions/{id}", get(poll).delete(remove))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = GeminiClient::new(
        format!("http://{addr}"),
        "gemini-4-argon".into(),
        "key".into(),
        true,
        None,
    );
    let sink = |_: &str| {};

    // 1. Standalone function_call without thought in SSE -> GET hydrates thought(signature) before DELETE, Step 2 replays it.
    *state.sse_frames_by_post.lock().unwrap() = vec![
        vec![
            json!({"event_type":"interaction.created","interaction":{"id":"bg-hyd-1","status":"in_progress"}}),
            json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"call-f1","name":"find_in_document","arguments":{}}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"arguments_delta","arguments":"{\"query\":\"5\"}"},"event_id":"ev-1"}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"interaction.completed","interaction":{"id":"bg-hyd-1","status":"requires_action"}}),
        ],
        vec![
            json!({"event_type":"interaction.created","interaction":{"id":"bg-hyd-2","status":"in_progress"}}),
            json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"Done"},"event_id":"ev-2"}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"interaction.completed","interaction":{"id":"bg-hyd-2","status":"completed"}}),
        ],
    ];
    *state.polled_payload.lock().unwrap() = json!({
        "id": "bg-hyd-1",
        "status": "requires_action",
        "steps": [
            {"type":"user_input","content":[{"type":"text","text":"update"}]},
            {"type":"thought","signature":"sig-hydrated-1"},
            {"type":"function_call","id":"call-f1","name":"find_in_document","arguments":{"query":"5"}}
        ],
        "usage": {"total_input_tokens": 10, "total_output_tokens": 4, "total_tokens": 14}
    });
    let step1 = client
        .chat_tools_stream(
            vec![ToolMessage::User("update".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("step 1 succeeds");
    let ToolChatResponse::Calls(calls1) = step1.response else {
        panic!("expected calls");
    };
    let meta1 = calls1[0].meta.as_ref().unwrap()["steps"]
        .as_array()
        .unwrap();
    assert_eq!(meta1.len(), 2, "thought + function_call hydrated from GET");
    assert_eq!(meta1[0]["type"], "thought");
    assert_eq!(meta1[0]["signature"], "sig-hydrated-1");
    assert_eq!(meta1[1]["type"], "function_call");
    assert_eq!(step1.usage.as_ref().and_then(|u| u.total), Some(14));
    assert_eq!(state.gets.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.events.lock().unwrap().as_slice(),
        ["POST#1", "GET:bg-hyd-1", "DELETE:bg-hyd-1"]
    );
    let step2 = client
        .chat_tools_stream(
            vec![
                ToolMessage::User("update".into()),
                ToolMessage::AssistantToolCalls(calls1),
                ToolMessage::ToolResult {
                    call_id: "call-f1".into(),
                    name: "find_in_document".into(),
                    content: "matched".into(),
                },
            ],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("stateless replay succeeds");
    assert!(matches!(step2.response, ToolChatResponse::Message(ref t) if t == "Done"));
    let replayed_input = state.posts.lock().unwrap()[1]["input"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(replayed_input[1]["type"], "thought");
    assert_eq!(replayed_input[1]["signature"], "sig-hydrated-1");
    assert_eq!(replayed_input[2]["type"], "function_call");

    // 2. google_search_call(sig) + google_search_result(sig) + function_call(no thought) -> GET restores thought before function_call.
    state.posts.lock().unwrap().clear();
    state.events.lock().unwrap().clear();
    state.gets.store(0, Ordering::SeqCst);
    *state.sse_frames_by_post.lock().unwrap() = vec![vec![
        json!({"event_type":"interaction.created","interaction":{"id":"bg-hyd-3","status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"google_search_call","id":"s-1","signature":""}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"google_search_call","signature":"sig-search","arguments":{"queries":["wi"]}},"event_id":"ev-s1"}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.start","index":1,"step":{"type":"google_search_result","call_id":"s-1","signature":""}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"google_search_result","signature":"sig-res","result":[]},"event_id":"ev-s2"}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"step.start","index":2,"step":{"type":"function_call","id":"call-f2","name":"find_in_document","arguments":{}}}),
        json!({"event_type":"step.delta","index":2,"delta":{"type":"arguments_delta","arguments":"{\"query\":\"wi\"}"},"event_id":"ev-s3"}),
        json!({"event_type":"step.stop","index":2}),
        json!({"event_type":"interaction.completed","interaction":{"id":"bg-hyd-3","status":"requires_action"}}),
    ]];
    *state.polled_payload.lock().unwrap() = json!({
        "id": "bg-hyd-3",
        "status": "requires_action",
        "steps": [
            {"type":"user_input","content":[{"type":"text","text":"search"}]},
            {"type":"google_search_call","id":"s-1","signature":"sig-search","arguments":{"queries":["wi"]}},
            {"type":"google_search_result","call_id":"s-1","signature":"sig-res","result":[]},
            {"type":"thought","signature":"sig-thought-after-search"},
            {"type":"function_call","id":"call-f2","name":"find_in_document","arguments":{"query":"wi"}}
        ]
    });
    let step3 = client
        .chat_tools_stream(
            vec![ToolMessage::User("search".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("mixed search hydration succeeds");
    let ToolChatResponse::Calls(calls3) = step3.response else {
        panic!("expected calls");
    };
    let meta3 = calls3[0].meta.as_ref().unwrap()["steps"]
        .as_array()
        .unwrap();
    assert_eq!(meta3.len(), 4);
    assert_eq!(meta3[0]["search_type"], "web_search");
    assert_eq!(meta3[2]["type"], "thought");
    assert_eq!(meta3[2]["signature"], "sig-thought-after-search");
    assert_eq!(state.gets.load(Ordering::SeqCst), 1);

    // 3. interaction.completed carries signed steps -> 0 GET calls.
    state.posts.lock().unwrap().clear();
    state.events.lock().unwrap().clear();
    state.gets.store(0, Ordering::SeqCst);
    *state.sse_frames_by_post.lock().unwrap() = vec![vec![
        json!({"event_type":"interaction.created","interaction":{"id":"bg-hyd-4","status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"call-f3","name":"find_in_document","arguments":{"query":"x"}}}),
        json!({"event_type":"step.stop","index":0}),
        json!({
            "event_type":"interaction.completed",
            "interaction":{
                "id":"bg-hyd-4",
                "status":"requires_action",
                "steps":[
                    {"type":"user_input","content":[{"type":"text","text":"hi"}]},
                    {"type":"thought","signature":"sig-terminal"},
                    {"type":"function_call","id":"call-f3","name":"find_in_document","arguments":{"query":"x"}}
                ]
            }
        }),
    ]];
    let step4 = client
        .chat_tools_stream(
            vec![ToolMessage::User("hi".into())],
            &[],
            ToolStreamSinks::output_only(&sink),
        )
        .await
        .expect("terminal steps hydrate without GET");
    let ToolChatResponse::Calls(calls4) = step4.response else {
        panic!("expected calls");
    };
    let meta4 = calls4[0].meta.as_ref().unwrap()["steps"]
        .as_array()
        .unwrap();
    assert_eq!(meta4.len(), 2);
    assert_eq!(meta4[0]["signature"], "sig-terminal");
    assert_eq!(state.gets.load(Ordering::SeqCst), 0);
    server.abort();

    // 4 & 5. StreamAssembler: replayed step.start by index does not duplicate, and empty/null delta does not clobber signature.
    let mut assembler = StreamAssembler::default();
    for ev in [
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","summary":[{"type":"text","text":"Plan"}]}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"sig-keep"},"event_id":"e1"}),
        // Replayed step.start on reconnect (no event_id on step.start)
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","summary":[{"type":"text","text":"Plan"}]}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":""},"event_id":"e2"}),
        json!({"event_type":"step.start","index":1,"step":{"type":"google_search_call","id":"g1","signature":"sig-call"}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"google_search_call","signature":""},"event_id":"e3"}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"google_search_call","signature":null},"event_id":"e4"}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"interaction.completed","interaction":{"status":"completed"}}),
    ] {
        let _ = assembler.apply(&ev).unwrap();
    }
    let (assembled, _) = assembler.finish();
    let steps = assembled["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2, "replayed step.start must not duplicate");
    assert_eq!(steps[0]["signature"], "sig-keep");
    assert_eq!(steps[1]["signature"], "sig-call");
}

#[cfg(test)]
#[tokio::test]
async fn ut_pap_968_gemini_protocol_and_signature_errors_are_retryable() {
    // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-968
    // COUNTEREXAMPLE: Gemini missing thought_signature SSE/HTTP error or
    // unusable requires_action after GET leaves is_transient() false and
    // strands the chat without Try again, or marks generic 400/401 transient.
    use axum::{
        extract::State,
        http::StatusCode,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct Case {
        mode: Arc<Mutex<&'static str>>,
    }

    async fn interact(State(st): State<Case>) -> axum::response::Response {
        let mode = *st.mode.lock().unwrap();
        match mode {
            "sse_sig" => {
                let frame = json!({
                    "event_type": "error",
                    "error": {
                        "code": "invalid_request",
                        "message": "Function call is missing a thought_signature in functionCall parts. This is required for tools to work correctly, and missing thought_signature may lead to degraded model performance. Additional data, function call `default_api:find_in_document` , position 4. Please refer to https://aistudio.google.com/docs/thought-signatures for more details."
                    }
                });
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(format!("data: {frame}\n\n")))
                    .unwrap()
            }
            "http_context" => (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":{"message":"contents[3].parts[0]: Tool type of tool_call part does not match with tool call context."}})),
            )
                .into_response(),
            "unusable_requires_action" => {
                let frames = [
                    json!({"event_type":"interaction.created","interaction":{"id":"bg-u1"}}),
                    json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":"t-only"}}),
                    json!({"event_type":"step.stop","index":0}),
                    json!({"event_type":"interaction.completed","interaction":{"id":"bg-u1","status":"requires_action"}}),
                ];
                let sse: String = frames.iter().map(|f| format!("data: {f}\n\n")).collect();
                axum::response::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(sse))
                    .unwrap()
            }
            "generic_400" => (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":{"message":"invalid function parameters"}})),
            )
                .into_response(),
            "auth_401" => (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":{"message":"API key not valid."}})),
            )
                .into_response(),
            _ => unreachable!(),
        }
    }

    async fn poll() -> Json<serde_json::Value> {
        Json(json!({
            "id": "bg-u1",
            "status": "requires_action",
            "steps": [{"type":"thought","signature":"t-only"}]
        }))
    }

    async fn remove() -> StatusCode {
        StatusCode::NO_CONTENT
    }

    use axum::response::IntoResponse;
    let state = Case::default();
    let app = Router::new()
        .route("/v1beta/interactions", post(interact))
        .route("/v1beta/interactions/{id}", get(poll).delete(remove))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = GeminiClient::new(
        format!("http://{addr}"),
        "gemini-4-argon".into(),
        "key".into(),
        false,
        None,
    );
    let sink = |_: &str| {};

    for (mode, expected_transient) in [
        ("sse_sig", true),
        ("http_context", true),
        ("unusable_requires_action", true),
        ("generic_400", false),
        ("auth_401", false),
    ] {
        *state.mode.lock().unwrap() = mode;
        let err = client
            .chat_tools_stream(
                vec![ToolMessage::User("hi".into())],
                &[],
                ToolStreamSinks::output_only(&sink),
            )
            .await
            .expect_err(mode);
        assert_eq!(err.is_transient(), expected_transient, "{mode}: {err}");
    }
    server.abort();
}

#[cfg(test)]
#[path = "gemini/replay_tests.rs"]
mod replay_tests;
