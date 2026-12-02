//! Privacy-safe transport failure facts (DET-PAP-013, issues #988 and #871).
//! Only typed flags and enum values are recorded — never an error's Display
//! or Debug, which can carry credentials, URLs or remote bytes.
use serde_json::json;

// CONFORMANCE: REQ-PAP-017 / UT-PAP-012
// COUNTEREXAMPLE: formatting nested Error strings reveals credentials/payload
// or loses the HTTP and OS cause behind a generic send failure.
pub(crate) fn flags(error: &reqwest::Error) -> serde_json::Value {
    json!({"builder":error.is_builder(),"request":error.is_request(),
        "connect":error.is_connect(),"timeout":error.is_timeout(),
        "body":error.is_body(),"decode":error.is_decode(),
        "redirect":error.is_redirect(),"status":error.is_status()})
}

pub(crate) fn causes(error: &(dyn std::error::Error + 'static)) -> Vec<serde_json::Value> {
    let mut causes = Vec::new();
    let mut source = Some(error);
    while let Some(error) = source {
        // Never format Error Display/Debug: even an io::Error can contain
        // arbitrary remote bytes. Typed enum/flag values are the allowlist.
        let mut cause = if let Some(error) = error.downcast_ref::<reqwest::Error>() {
            json!({"kind":"reqwest","flags":flags(error)})
        } else if let Some(error) = error.downcast_ref::<hyper_util::client::legacy::Error>() {
            json!({"kind":"hyper_util","connect":error.is_connect()})
        } else if let Some(error) = error.downcast_ref::<hyper::Error>() {
            json!({"kind":"hyper","flags":{
                "parse":error.is_parse(),"parse_status":error.is_parse_status(),
                "parse_too_large":error.is_parse_too_large(),"user":error.is_user(),
                "canceled":error.is_canceled(),"closed":error.is_closed(),
                "incomplete_message":error.is_incomplete_message(),
                "body_write_aborted":error.is_body_write_aborted(),
                "shutdown":error.is_shutdown(),"timeout":error.is_timeout()}})
        } else if let Some(error) = error.downcast_ref::<std::io::Error>() {
            json!({"kind":"io","io_kind":format!("{:?}",error.kind()),
                "raw_os_error":error.raw_os_error()})
        } else {
            json!({"kind":"opaque"})
        };
        cause["index"] = json!(causes.len());
        causes.push(cause);
        source = error.source();
    }
    causes
}

/// The single word a person can act on for a failed transfer (issue #871).
pub(crate) fn category(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "could not connect"
    } else if error.is_body() || error.is_decode() {
        "connection dropped mid-answer"
    } else if error.is_request() {
        "request failed in transit"
    } else {
        "transport failure"
    }
}

/// One JSON line on the process-private stderr. A recording failure never
/// replaces the provider result it describes.
pub(crate) fn report(
    event: &str,
    operation: &str,
    stage: &str,
    started: std::time::Instant,
    error: &reqwest::Error,
) -> serde_json::Value {
    let record = json!({"schema":1,"event":event,"operation":operation,"stage":stage,
        "elapsed_us":started.elapsed().as_micros(),"category":category(error),
        "flags":flags(error),"causes":causes(error)});
    let mut stderr = std::io::stderr().lock();
    let _ = serde_json::to_writer(&mut stderr, &record);
    let _ = std::io::Write::write_all(&mut stderr, b"\n");
    record
}
