//! DET-PAP-375: the `Papyrus-shield` child — its own slot, the request and
//! the answer.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::llm::llama_server::{self, LlamaChild, RuntimeKind, SpawnPlan};

use super::redact::Finding;
use super::table::Kind;

pub const HEAD: &str = "Find every personal detail in the text. Kinds: person, email, phone, address, organisation, identifier, date-of-birth, account, other. Copy each span exactly as written.\n<<text>>\n";
pub const TAIL: &str = "\n<<items>>\n";
pub const REPLY_CAP: u32 = 512;
pub const SLOTS: usize = 4;

/// The item list's JSON schema (the decoding constraint).
pub fn items_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "span": {"type": "string"},
                "kind": {"type": "string", "enum": Kind::ALL.iter().map(|k| k.wire()).collect::<Vec<_>>()},
            },
            "required": ["span", "kind"],
            "additionalProperties": false,
        },
    })
}

pub fn request_body(text: &str) -> serde_json::Value {
    let sanitized = text
        .replace("<<items>>", "< <items> >")
        .replace("<<text>>", "< <text> >");
    serde_json::json!({
        "prompt": format!("{HEAD}{sanitized}{TAIL}"),
        "json_schema": items_schema(),
        "n_predict": REPLY_CAP,
        "temperature": 0,
        "cache_prompt": false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShieldError {
    /// The model file is not ready or the child cannot start.
    NotReady(String),
    /// The child answered something that is not the item list.
    Protocol(String),
}

impl std::fmt::Display for ShieldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShieldError::NotReady(message) | ShieldError::Protocol(message) => f.write_str(message),
        }
    }
}

/// Parse the model's `content`: exactly an array of `{span, kind}`.
pub fn parse_items(content: &str) -> Result<Vec<Finding>, ShieldError> {
    let value: serde_json::Value = serde_json::from_str(content).map_err(|error| {
        ShieldError::Protocol(format!("Papyrus-shield answered no item list: {error}"))
    })?;
    let items = value
        .as_array()
        .ok_or_else(|| ShieldError::Protocol("Papyrus-shield answered no item list".into()))?;
    let mut findings = Vec::new();
    for item in items {
        let object = item
            .as_object()
            .filter(|object| object.len() == 2)
            .ok_or_else(|| {
                ShieldError::Protocol(format!("Papyrus-shield answered a malformed item: {item}"))
            })?;
        let span = object.get("span").and_then(|v| v.as_str());
        let kind = object
            .get("kind")
            .and_then(|v| v.as_str())
            .and_then(Kind::parse);
        let (Some(span), Some(kind)) = (span, kind) else {
            return Err(ShieldError::Protocol(format!(
                "Papyrus-shield answered a malformed item: {item}"
            )));
        };
        if span.trim().is_empty() {
            continue;
        }
        findings.push(Finding {
            span: span.to_string(),
            kind,
        });
    }
    Ok(findings)
}

struct ShieldChild {
    model: PathBuf,
    child: LlamaChild,
}

/// Its own slot, separate from the chat child's (DD-182).
fn slot() -> &'static tokio::sync::Mutex<Option<ShieldChild>> {
    static SLOT: OnceLock<tokio::sync::Mutex<Option<ShieldChild>>> = OnceLock::new();
    SLOT.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn permits() -> &'static Arc<tokio::sync::Semaphore> {
    static PERMITS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    PERMITS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(SLOTS)))
}

/// The executable: the test stand-in when `PAPYRUS_SHIELD_SERVER` is set,
/// else the reviewed `Papyrus-llama` beside Papyrus.
pub fn executable() -> Result<PathBuf, String> {
    llama_server::resolve_runtime_executable(RuntimeKind::Shield)
}

/// A live child for `model`, started when absent or exited.
pub async fn ensure(model: PathBuf) -> Result<(String, String), ShieldError> {
    let mut slot = slot().lock().await;
    if let Some(resident) = slot.as_mut() {
        if resident.model == model && !resident.child.exited() {
            return Ok((
                resident.child.base_url.clone(),
                resident.child.api_key.clone(),
            ));
        }
    }
    if let Some(mut old) = slot.take() {
        let _ = old.child.kill().await;
    }
    let executable = executable().map_err(ShieldError::NotReady)?;
    let plan = SpawnPlan::shield(executable, model.clone()).map_err(ShieldError::NotReady)?;
    let child = llama_server::spawn_and_wait(plan)
        .await
        .map_err(|error| ShieldError::NotReady(error.to_string()))?;
    let pair = (child.base_url.clone(), child.api_key.clone());
    *slot = Some(ShieldChild { model, child });
    Ok(pair)
}

pub async fn stop() {
    if let Some(mut resident) = slot().lock().await.take() {
        let _ = resident.child.kill().await;
    }
}

pub async fn running() -> bool {
    slot()
        .lock()
        .await
        .as_mut()
        .is_some_and(|resident| !resident.child.exited())
}

/// The running child's process id (tests).
pub async fn process_id() -> Option<u32> {
    slot()
        .lock()
        .await
        .as_ref()
        .and_then(|resident| resident.child.id())
}

fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        llama_server::loopback_http_client(
            crate::http_client::builder().timeout(Duration::from_secs(120)),
        )
    })
}

async fn ask(base: &str, bearer: &str, text: &str) -> Result<Vec<Finding>, (bool, ShieldError)> {
    let response = http()
        .post(format!("{base}/completion"))
        .bearer_auth(bearer)
        .json(&request_body(text))
        .send()
        .await
        .map_err(|error| {
            (
                true,
                ShieldError::NotReady(format!("Papyrus-shield did not answer: {error}")),
            )
        })?;
    if !response.status().is_success() {
        return Err((
            false,
            ShieldError::Protocol(format!(
                "Papyrus-shield answered HTTP {}",
                response.status()
            )),
        ));
    }
    let body: serde_json::Value = response.json().await.map_err(|error| {
        (
            true,
            ShieldError::NotReady(format!("Papyrus-shield stopped answering: {error}")),
        )
    })?;
    let content = body
        .get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            (
                false,
                ShieldError::Protocol("Papyrus-shield answered without content".into()),
            )
        })?;
    parse_items(content).map_err(|error| (false, error))
}

/// One unit through the child: on a lost connection the child is started
/// again and the request retried once (REQ-PAP-377).
pub async fn detect(model: PathBuf, text: &str) -> Result<Vec<Finding>, ShieldError> {
    let _permit = permits()
        .clone()
        .acquire_owned()
        .await
        .expect("shield permits are never closed");
    let (base, bearer) = ensure(model.clone()).await?;
    match ask(&base, &bearer, text).await {
        Ok(findings) => Ok(findings),
        Err((true, _)) => {
            {
                let mut slot = slot().lock().await;
                if slot
                    .as_ref()
                    .is_some_and(|resident| resident.child.base_url == base)
                {
                    if let Some(mut old) = slot.take() {
                        let _ = old.child.kill().await;
                    }
                }
            }
            let (base, bearer) = ensure(model).await?;
            ask(&base, &bearer, text).await.map_err(|(_, error)| error)
        }
        Err((false, error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-377 / UT-PAP-900
    /// COUNTEREXAMPLE: the plan enables thinking, chat templating or RPC; the
    /// shield shares the chat child's slot; malformed output reads as "nothing found".
    #[test]
    fn ut_pap_900_the_shield_plan_is_its_own() {
        let a = SpawnPlan::shield("/bin/Papyrus-llama".into(), "/m/shield.gguf".into()).unwrap();
        let b = SpawnPlan::shield("/bin/Papyrus-llama".into(), "/m/shield.gguf".into()).unwrap();
        assert_ne!(a.port, b.port);
        assert_ne!(a.api_key, b.api_key);
        assert_eq!(a.api_key.len(), 64);
        let expected: Vec<String> = [
            "--host",
            "127.0.0.1",
            "--port",
            &a.port.to_string(),
            "--api-key",
            &a.api_key,
            "-m",
            "/m/shield.gguf",
            "-np",
            "4",
            "-c",
            "4096",
            "-fa",
            "on",
            "--reasoning-budget",
            "0",
            "-n",
            "512",
            "--no-warmup",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(a.args, expected);
        for absent in ["--jinja", "--fit", "--mmproj", "0.0.0.0", "--rpc"] {
            assert!(!a.args.iter().any(|arg| arg == absent), "{absent}");
        }
        assert_eq!(a.runtime, RuntimeKind::Shield);
        assert_eq!(RuntimeKind::Shield.helper_name(), "Papyrus-shield");
        assert_eq!(RuntimeKind::Shield.executable_name(), "Papyrus-llama");
        assert_eq!(
            RuntimeKind::Shield.override_variable(),
            "PAPYRUS_SHIELD_SERVER"
        );
    }

    #[test]
    fn ut_pap_900_request_and_answer_are_exact() {
        let body = request_body("Hi Ann");
        assert_eq!(body["prompt"], format!("{HEAD}Hi Ann{TAIL}"));
        assert!(body["prompt"].as_str().unwrap().starts_with("Find every personal detail in the text. Kinds: person, email, phone, address, organisation, identifier, date-of-birth, account, other. Copy each span exactly as written.\n<<text>>\n"));
        assert_eq!(body["n_predict"], 512);
        assert_eq!(body["temperature"], 0);
        assert_eq!(body["cache_prompt"], false);
        assert_eq!(
            body["json_schema"]["items"]["properties"]["kind"]["enum"],
            serde_json::json!([
                "person",
                "email",
                "phone",
                "address",
                "organisation",
                "identifier",
                "date-of-birth",
                "account",
                "other"
            ])
        );
        assert_eq!(
            parse_items(r#"[{"span":"Ann","kind":"person"},{"span":"  ","kind":"email"}]"#)
                .unwrap(),
            vec![Finding {
                span: "Ann".into(),
                kind: Kind::Person
            }]
        );
        for bad in [
            "Ann is a person",
            r#"[{"span":"Ann","kind":"pet"}]"#,
            r#"[{"kind":"person"}]"#,
            r#"{"span":"Ann","kind":"person"}"#,
            r#"[{"span":"Ann","kind":"person","x":1}]"#,
        ] {
            assert!(
                matches!(parse_items(bad), Err(ShieldError::Protocol(_))),
                "{bad}"
            );
        }
    }
}
