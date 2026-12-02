//! Private xAI transport for journaled sessions (DET-PAP-271).
use super::{context::protocol, session::Session, LlmError, ToolStreamSinks, XaiClient};
use futures::StreamExt;
use serde_json::Value;
pub(super) const EXPIRED_HEAD: &str = "grok_previous_response_missing";

/// Issue #871 / DET-PAP-271: a transport failure keeps its cause — the stage,
/// the elapsed time and the allowlisted transport facts go to the private
/// stderr record, and the visible message names what happened in a few words.
/// Never the error's own text, which can carry URLs or remote bytes.
pub(super) fn transport_failure(
    operation: &str,
    stage: &str,
    started: std::time::Instant,
    error: &reqwest::Error,
    message: &str,
) -> LlmError {
    let record = crate::llm::transport_diagnostics::report(
        "xai_transport_failure",
        operation,
        stage,
        started,
        error,
    );
    let category = record["category"].as_str().unwrap_or("transport failure");
    // DET-PAP-403: a lost connection is temporary for the author.
    LlmError::transient(protocol(&format!("{message} ({category})")))
}

async fn response_json(response: reqwest::Response) -> Result<Value, LlmError> {
    response_json_from(response, "response", std::time::Instant::now()).await
}

async fn response_json_from(
    response: reqwest::Response,
    operation: &str,
    started: std::time::Instant,
) -> Result<Value, LlmError> {
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            transport_failure(
                operation,
                "body",
                started,
                &error,
                "response interrupted; not retried",
            )
        })?;
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| protocol("malformed response"))
}

impl XaiClient {
    pub(super) async fn compact_request(&self, body: &Value) -> Result<Value, LlmError> {
        let started = std::time::Instant::now();
        let response = self
            .http
            .post(format!(
                "{}/v1/responses/compact",
                self.base_url.trim_end_matches('/')
            ))
            .bearer_auth(&self.api_key)
            .json(body)
            .timeout(crate::llm::GENERATION_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                transport_failure(
                    "compaction",
                    "submit",
                    started,
                    &error,
                    "compaction failed; prior context was kept",
                )
            })?;
        if !response.status().is_success() {
            return Err(protocol("compaction refused; prior context was kept"));
        }
        response_json_from(response, "compaction", started).await
    }

    pub(super) async fn session_request(
        &self,
        session: &Session,
        body: &Value,
        sinks: Option<ToolStreamSinks<'_>>,
    ) -> Result<Value, LlmError> {
        let started = std::time::Instant::now();
        let response = self.http.post(format!("{}/v1/responses",self.base_url.trim_end_matches('/')))
            .bearer_auth(&self.api_key).json(body).timeout(crate::llm::GENERATION_TIMEOUT).send().await
            .map_err(|error| transport_failure("generation", "submit", started, &error, "generation connection failed; remote ownership may be unresolved and the request was not retried"))?;
        if !response.status().is_success() {
            let status = response.status();
            if status.is_client_error() {
                session.rejected_request()?;
            }
            let error = response_json(response).await.unwrap_or_default();
            if matches!(status.as_u16(), 400 | 404)
                && body.get("previous_response_id").is_some()
                && matches!(
                    error["error"]["code"].as_str(),
                    Some("response_not_found" | "previous_response_not_found")
                )
            {
                return Err(LlmError::Unavailable(EXPIRED_HEAD.into()));
            }
            return Err(self.provider_refusal("generation", status, &error));
        }
        let Some(sinks) = sinks else {
            return response_json_from(response, "generation", started).await;
        };
        let mut stream = response.bytes_stream();
        let mut buffer = Vec::new();
        let mut completed = None;
        let mut digest = |line: &[u8]| -> Result<(), LlmError> {
            let line =
                std::str::from_utf8(line).map_err(|_| protocol("invalid stream encoding"))?;
            let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                return Ok(());
            };
            if data.is_empty() || data == "[DONE]" {
                return Ok(());
            }
            let payload: Value =
                serde_json::from_str(data).map_err(|_| protocol("invalid stream data"))?;
            match payload["type"].as_str() {
                Some("response.created") => {
                    let id = payload["response"]["id"]
                        .as_str()
                        .ok_or_else(|| protocol("missing created-response id"))?;
                    session.acknowledged(self, id, false)?;
                }
                Some("response.output_text.delta") => {
                    if let Some(text) = payload["delta"].as_str() {
                        (sinks.output)(text);
                    }
                }
                Some("response.reasoning_summary_text.delta")
                | Some("response.reasoning_text.delta") => {
                    if let Some(text) = payload["delta"].as_str() {
                        (sinks.reasoning_summary)(text);
                    }
                }
                Some("response.completed") => {
                    completed = Some(payload["response"].clone());
                }
                Some("response.failed") | Some("error") => {
                    let error = if payload["type"] == "response.failed" {
                        &payload["response"]
                    } else {
                        &payload
                    };
                    return Err(self.provider_refusal(
                        "generation",
                        reqwest::StatusCode::BAD_REQUEST,
                        error,
                    ));
                }
                _ => {} // encrypted/private item events never become display text
            }
            Ok(())
        };
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                transport_failure(
                    "generation",
                    "stream",
                    started,
                    &error,
                    "generation stream interrupted; not retried",
                )
            })?;
            buffer.extend_from_slice(&chunk);
            while let Some(index) = buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = buffer.drain(..=index).collect();
                digest(&line)?;
            }
        }
        if !buffer.is_empty() {
            digest(&buffer)?;
        }
        completed.ok_or_else(|| protocol("stream ended without completion; not retried"))
    }
}

#[cfg(test)]
mod transport_failure_tests {
    use super::*;
    use futures::StreamExt;
    use std::io::{Read, Write};

    /// CONFORMANCE: REQ-PAP-275 / UT-PAP-772
    /// COUNTEREXAMPLE: the pre-#871 transport maps every reqwest failure to
    /// "generation stream interrupted; not retried" and discards the cause, so
    /// a timeout, a refused connection and a dropped answer look the same.
    #[tokio::test]
    async fn ut_pap_772_xai_transport_failures_keep_stage_category_and_cause() {
        let secret = "PRIVATE-KEY-871";
        let client = crate::http_client::client();

        // A refused connection at submission.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let started = std::time::Instant::now();
        let refused = client
            .post(format!(
                "http://127.0.0.1:{port}/v1/responses?token={secret}"
            ))
            .bearer_auth(secret)
            .send()
            .await
            .unwrap_err();
        let record = crate::llm::transport_diagnostics::report(
            "xai_transport_failure",
            "generation",
            "submit",
            started,
            &refused,
        );
        assert_eq!(record["schema"], 1);
        assert_eq!(record["event"], "xai_transport_failure");
        assert_eq!(record["operation"], "generation");
        assert_eq!(record["stage"], "submit");
        assert!(record["elapsed_us"].is_u64());
        assert_eq!(record["category"], "could not connect");
        assert_eq!(record["flags"]["connect"], true);
        assert!(!record["causes"].as_array().unwrap().is_empty());
        assert!(
            !record.to_string().contains(secret),
            "no URL, header or remote text"
        );
        let visible = transport_failure(
            "generation",
            "submit",
            started,
            &refused,
            "generation connection failed; the request was not retried",
        )
        .to_string();
        assert!(
            visible.ends_with(
                "generation connection failed; the request was not retried (could not connect)"
            ),
            "{visible}"
        );
        assert!(
            !visible.contains(secret) && !visible.contains("127.0.0.1"),
            "{visible}"
        );

        // An answer that drops in the middle of the stream.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 100000\r\n\r\ndata: {\"type\":\"response.created\"}\n\n")
                .unwrap();
            // Closing early leaves the declared body incomplete.
        });
        let started = std::time::Instant::now();
        let response = client
            .get(format!("http://{address}/v1/responses"))
            .send()
            .await
            .unwrap();
        server.join().unwrap();
        let mut stream = response.bytes_stream();
        let mut dropped = None;
        while let Some(chunk) = stream.next().await {
            if let Err(error) = chunk {
                dropped = Some(error);
                break;
            }
        }
        let dropped = dropped.expect("the truncated body fails");
        let record = crate::llm::transport_diagnostics::report(
            "xai_transport_failure",
            "generation",
            "stream",
            started,
            &dropped,
        );
        assert_eq!(record["stage"], "stream");
        assert_eq!(record["category"], "connection dropped mid-answer");
        assert!(
            record["flags"]["body"].as_bool().unwrap()
                || record["flags"]["decode"].as_bool().unwrap()
        );
        let visible = transport_failure(
            "generation",
            "stream",
            started,
            &dropped,
            "generation stream interrupted; not retried",
        )
        .to_string();
        assert!(
            visible.ends_with(
                "generation stream interrupted; not retried (connection dropped mid-answer)"
            ),
            "{visible}"
        );
    }
}
