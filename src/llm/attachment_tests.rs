//! Provider-bound submission assertions; local endpoints do not claim live acceptance.
use super::*;
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

type RecordedRequests = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

pub struct Endpoint {
    pub url: String,
    pub requests: RecordedRequests,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        self.server.abort();
    }
}
pub async fn endpoint(reply: Value) -> Endpoint {
    type Data = (Value, RecordedRequests);
    async fn respond(
        State((reply, requests)): State<Data>,
        OriginalUri(uri): OriginalUri,
        body: Bytes,
    ) -> axum::response::Response {
        requests
            .lock()
            .unwrap()
            .push((uri.path().into(), body.to_vec()));
        if uri.path().ends_with("/files") {
            if let Some(status) = reply["_upload_status"].as_u64() {
                let after = reply["_upload_after"].as_u64().unwrap_or(0) as usize;
                let count = requests
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(p, _)| p.ends_with("/files"))
                    .count();
                if count > after {
                    return (
                        axum::http::StatusCode::from_u16(status as u16).unwrap(),
                        Json(json!({"error":{"message":"file too large for provider"}})),
                    )
                        .into_response();
                }
            }
            return Json(json!({"id":"file-submitted"})).into_response();
        }
        if let Some(status) = reply["_status"].as_u64() {
            return (
                axum::http::StatusCode::from_u16(status as u16).unwrap(),
                Json(reply),
            )
                .into_response();
        }
        Json(reply).into_response()
    }
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/{*path}",
            post(respond).delete(|| async { axum::http::StatusCode::NO_CONTENT }),
        )
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state((reply, requests.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Endpoint {
        url,
        requests,
        server,
    }
}
pub fn file(mime: &str, size: usize) -> ToolMessage {
    let mut bytes = vec![b'x'; size];
    if mime == "application/pdf" {
        bytes[..5].copy_from_slice(b"%PDF-");
    }
    if mime == "image/png" {
        bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    }
    ToolMessage::FileResult {
        call_id: "file-call".into(),
        name: "upload_file".into(),
        content: "approved".into(),
        file: FileInput {
            name: "approved-file".into(),
            mime_type: mime.into(),
            bytes: Arc::new(bytes),
            page_range: None,
        },
    }
}
// CONFORMANCE: REQ-PAP-084 / UT-PAP-062
// COUNTEREXAMPLE: a hosted adapter changes a header or any payload byte before submission.
// Assert the actual body at the hosted provider boundary, including every byte.
pub fn assert_inline(endpoint: &Endpoint, size: usize, mime: &str) {
    assert_inline_count(endpoint, size, 1, mime);
}

pub fn assert_inline_count(endpoint: &Endpoint, size: usize, count: usize, mime: &str) {
    use base64::Engine;
    fn collect(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::String(s) if s.starts_with("data:") => {
                found.push(s.split_once(',').unwrap().1.into());
            }
            Value::Object(o) => {
                if let Some(s) = o.get("data").and_then(Value::as_str) {
                    found.push(s.into());
                }
                for (k, v) in o {
                    if k != "data" {
                        collect(v, found);
                    }
                }
            }
            Value::Array(a) => {
                for v in a {
                    collect(v, found)
                }
            }
            _ => {}
        }
    }
    let requests = endpoint.requests.lock().unwrap();
    let (_, body) = requests.last().expect("provider was reached");
    let value: Value = serde_json::from_slice(body).unwrap();
    let mut found = Vec::new();
    collect(&value, &mut found);
    assert_eq!(
        found.len(),
        count,
        "every original encoded file reaches the provider"
    );
    for encoded in found {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(bytes.len(), size);
        let ToolMessage::FileResult { file, .. } = file(mime, size) else {
            unreachable!()
        };
        assert_eq!(
            bytes.as_slice(),
            file.bytes.as_slice(),
            "every original byte, including the header"
        );
    }
}

#[tokio::test]
async fn ut_pap_062_hosted_inline_attachments_have_no_local_size_gate() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: a >20 MiB inline file is rejected before the selected provider receives its original bytes.
    let size = 20 * 1024 * 1024 + 1;
    let chat = json!({"choices":[{"message":{"role":"assistant","content":"accepted"}}]});
    let endpoint = endpoint(chat).await;
    let moonshot =
        moonshot::MoonshotClient::new(endpoint.url.clone(), "model".into(), "synthetic".into());
    moonshot
        .chat_tools_whole(vec![file("image/png", size)], &[])
        .await
        .unwrap();
    assert_inline(&endpoint, size, "image/png");
    let endpoint=crate::llm::attachment_tests::endpoint(json!({"id":"r","output":[{"type":"message","content":[{"type":"output_text","text":"accepted"}]}]})).await;
    let xai = xai::XaiClient::new(
        endpoint.url.clone(),
        "model".into(),
        "synthetic".into(),
        false,
    );
    xai.chat_tools_whole(vec![file("image/png", size)], &[])
        .await
        .unwrap();
    assert_inline(&endpoint, size, "image/png");
}

#[tokio::test]
async fn ut_pap_062_gemini_submits_large_pdf_audio_and_aggregate() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: Gemini's former PDF, audio or aggregate limit prevents original submission.
    let reply =
        json!({"steps":[{"type":"model_output","content":[{"type":"text","text":"accepted"}]}]});
    for (mime, size, count) in [
        ("application/pdf", 51 * 1024 * 1024, 2),
        ("audio/wav", 21 * 1024 * 1024, 1),
        ("image/png", 101 * 1024 * 1024, 1),
    ] {
        let endpoint = endpoint(reply.clone()).await;
        let client = gemini::GeminiClient::new(
            endpoint.url.clone(),
            "model".into(),
            "synthetic".into(),
            false,
            None,
        );
        let message = file(mime, size);
        client
            .chat_tools_whole(vec![message; count], &[])
            .await
            .unwrap();
        assert_inline_count(&endpoint, size, count, mime);
        assert_eq!(endpoint.requests.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn ut_pap_062_multipart_adapters_submit_above_old_limits() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-062
    // COUNTEREXAMPLE: xAI's 48 MiB or Moonshot's 100 MiB cap prevents Files API submission.
    for (provider, mime, size) in [
        ("xai", "application/pdf", 48 * 1024 * 1024 + 1),
        ("moonshot", "video/mp4", 100 * 1024 * 1024 + 1),
    ] {
        let endpoint =
            endpoint(json!({"_status":413,"error":{"message":"context too large for provider"}}))
                .await;
        let client: Box<dyn LlmClient> = if provider == "xai" {
            Box::new(xai::XaiClient::new(
                endpoint.url.clone(),
                "model".into(),
                "synthetic".into(),
                false,
            ))
        } else {
            Box::new(moonshot::MoonshotClient::new(
                endpoint.url.clone(),
                "model".into(),
                "synthetic".into(),
            ))
        };
        let error = client
            .chat_tools_whole(vec![file(mime, size)], &[])
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("context too large for provider"),
            "{error}"
        );
        let requests = endpoint.requests.lock().unwrap();
        assert_eq!(requests[0].0, "/v1/files");
        assert_eq!(
            requests.len(),
            2,
            "upload then rejected inference, no blind retry"
        );
        assert!(requests[0].1.len() > size);
    }
}
