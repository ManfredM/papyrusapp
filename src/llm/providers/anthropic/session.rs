//! Local Messages replay; no server conversation identifier (REQ-PAP-273).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ConversationScope, HistoryAvailability, LlmClient};

    fn client() -> AnthropicClient {
        AnthropicClient {
            session: None,
            base_url: "https://fixture.invalid".into(),
            inference_geo: None,
            api_key: "secret-test".into(),
            model: "fixture-model".into(),
            effort: None,
            max_tokens: 4096,
            adaptive_thinking: false,
            web_search: false,
            http: super::super::http_client(),
        }
    }

    #[test]
    fn ut_pap_644_guard_removal_keeps_large_complete_replay() {
        // CONFORMANCE: REQ-PAP-352 / UT-PAP-644
        // COUNTEREXAMPLE: crossing 128 KiB drops early entries or an oversized newest message.
        for size in [0, 10, 140_000] {
            let text = format!("FIRST{}LAST", "界".repeat(size));
            let history = vec![
                ToolMessage::User("early".into()),
                ToolMessage::Assistant(text.clone()),
                ToolMessage::User(text.clone()),
                ToolMessage::Assistant("done".into()),
            ];
            let replay = canonical(&history).unwrap();
            assert_eq!(replay.len(), 4);
            for (index, expected) in ["early", text.as_str(), text.as_str(), "done"]
                .iter()
                .enumerate()
            {
                let item = &replay[index];
                assert_eq!(item["content"][0]["text"], *expected, "entry {index}");
                assert_eq!(
                    item["role"],
                    if index % 2 == 0 { "user" } else { "assistant" }
                );
            }
            let root = tempfile::tempdir().unwrap();
            let scope = crate::llm::ConversationScope {
                profile_dir: root.path(),
                document_id: "large",
            };
            let session = Session::bind(&client(), scope, &history).unwrap();
            assert_eq!(session.prefix, replay);
            let rebound = Session::bind(&client(), scope, &history).unwrap();
            assert_eq!(rebound.prefix, replay);
        }
        assert!(canonical(&[]).unwrap().is_empty());
        assert!(canonical(&[ToolMessage::System("private".into())])
            .unwrap()
            .is_empty());
    }
    #[test]
    fn ut_pap_478_anthropic_pause_then_local_tool_preserves_native_exchange() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: rebuilding from generic tool calls loses the earlier
        // server pause, or appending both native and reconstructed calls duplicates it.
        let directory = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: directory.path(),
            document_id: "a",
        };
        let session = Session::bind(&client(), scope, &[]).unwrap();
        let user = json!({"role":"user","content":[{"type":"text","text":"work"}]});
        let mut first = json!({"messages":[user.clone()]});
        session.prepend(&mut first).unwrap();
        let pause = json!({"role":"assistant","content":[{"type":"server_tool_use","id":"pause-1","name":"web_search","input":{"query":"q"},"extension":71}]});
        first["messages"]
            .as_array_mut()
            .unwrap()
            .push(pause.clone());
        let native_call = json!({"type":"tool_use","id":"read-1","name":"get_outline","input":{}});
        session
            .record(&first, vec![native_call.clone()], false)
            .unwrap();
        let result = json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"read-1","content":"SELECTED"}]});
        let mut next = json!({"messages":[user, {"role":"assistant","content":[native_call.clone()]}, result.clone()]});
        session.prepend(&mut next).unwrap();
        let messages = next["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1], pause);
        assert_eq!(messages[2]["content"][0]["id"], "read-1");
        assert_eq!(messages[2]["content"][0]["name"], "get_outline");
        assert_eq!(messages[2]["content"][0]["input"], json!({}));
        assert_eq!(messages[3], result);
        assert_eq!(next.to_string().matches("pause-1").count(), 1);
        assert_eq!(next.to_string().matches("\"type\":\"tool_use\"").count(), 1);
    }

    #[tokio::test]
    async fn ut_pap_478_anthropic_durable_replay_scope_and_recovery() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: reopening loses native/private fields, duplicates input,
        // shares another document/account/model, or promotes an unfinished turn.
        let directory = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: directory.path(),
            document_id: "a",
        };
        let owner = client();
        let history = vec![
            ToolMessage::User("remember early".into()),
            ToolMessage::Assistant("agreed".into()),
        ];
        let session = Session::bind(&owner, scope, &history).unwrap();
        let mut body =
            json!({"messages":[{"role":"user","content":[{"type":"text","text":"next"}]}]});
        session.prepend(&mut body).unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        let output = vec![
            json!({"type":"thinking","thinking":"PRIVATE","signature":"signature-sentinel","extension":{"x":71}}),
            json!({"type":"text","text":"done","citations":[{"type":"web_search_result_location","url":"https://fixture.invalid"}]}),
        ];
        session.record(&body, output.clone(), true).unwrap();
        let mut complete = history.clone();
        complete.extend([
            ToolMessage::User("next".into()),
            ToolMessage::Assistant("done".into()),
        ]);
        session.finish(&complete).unwrap();
        let saved: Saved =
            serde_json::from_slice(&crate::library_fs::read(document_path(scope)).unwrap())
                .unwrap();
        assert_eq!(saved.version, 1);
        assert_eq!(saved.endpoint, "https://fixture.invalid");
        assert_eq!(saved.account, crate::ledger::content_hash(b"secret-test"));
        assert_eq!(saved.model, "fixture-model");
        assert_eq!(saved.history_digest, digest(&complete).unwrap());
        assert!(!saved.incomplete);
        assert_eq!(saved.messages.len(), 4);
        assert_eq!(saved.messages[3]["content"], json!(output));
        assert_eq!(saved.messages[3]["role"], "assistant");
        assert!(
            !String::from_utf8(crate::library_fs::read(document_path(scope)).unwrap())
                .unwrap()
                .contains("secret-test")
        );
        for (field, value) in output[0].as_object().unwrap() {
            assert_eq!(saved.messages[3]["content"][0][field], *value, "{field}");
        }
        for (field, value) in output[1].as_object().unwrap() {
            assert_eq!(saved.messages[3]["content"][1][field], *value, "{field}");
        }
        let reopened = Session::bind(&owner, scope, &complete).unwrap();
        assert_eq!(reopened.prefix, saved.messages);
        // Interrupted bind never promotes private content even if a recorder runs.
        reopened.finish(&complete).unwrap();
        let interrupted = Session::bind(&owner, scope, &complete).unwrap();
        assert_eq!(interrupted.prefix, canonical(&complete).unwrap());
        for variant in 0..4 {
            // Restore a completed journal before independently varying scope.
            write(&document_path(scope), &saved).unwrap();
            let mut different = owner.clone();
            let mut changed_history = complete.clone();
            match variant {
                0 => different.api_key = "other".into(),
                1 => different.model = "other".into(),
                2 => different.base_url = "https://other.invalid".into(),
                _ => changed_history[0] = ToolMessage::User("changed".into()),
            }
            let rebound = Session::bind(&different, scope, &changed_history).unwrap();
            assert_eq!(rebound.prefix, canonical(&changed_history).unwrap());
        }
        for other in [
            ConversationScope {
                document_id: "b",
                ..scope
            },
            ConversationScope {
                profile_dir: &directory.path().join("identity-b"),
                document_id: "a",
            },
        ] {
            let rebound = Session::bind(&owner, other, &[]).unwrap();
            assert!(rebound.prefix.is_empty());
        }
        let bound = owner
            .bind_conversation(scope, &complete)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bound.context.history, HistoryAvailability::Included);
        assert!(bound.context.requires_document_revision);
        assert!(owner.session.is_none());
        crate::library_fs::write(document_path(scope), b"corrupt").unwrap();
        assert!(owner.bind_conversation(scope, &complete).await.is_err());
        assert_eq!(
            crate::library_fs::read(document_path(scope)).unwrap(),
            b"corrupt"
        );
    }

    #[test]
    fn ut_pap_984_anthropic_journal_strips_thinking_on_binding_change() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-984
        // COUNTEREXAMPLE: a journalled thinking block is replayed after the
        // system prompt or tool set changed, which Claude answers with 400
        // "Invalid `signature` in `thinking` block" (issue #1617).
        let directory = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: directory.path(),
            document_id: "a",
        };
        let owner = client();
        let history = vec![
            ToolMessage::User("first".into()),
            ToolMessage::Assistant("done".into()),
        ];
        let thinking = json!({"type":"thinking","thinking":"","signature":"bound-signature"});
        let redacted = json!({"type":"redacted_thinking","data":"opaque"});
        let call = json!({"type":"tool_use","id":"read-1","name":"get_outline","input":{}});
        let text = json!({"type":"text","text":"done"});
        let system = json!([{"type":"text","text":"stable"}]);
        let tools = json!([{"name":"get_outline"}]);
        let request = |system: &Value, tools: &Value, text: &str| json!({"system":system,"tools":tools,"messages":[{"role":"user","content":[{"type":"text","text":text}]}]});
        // Record turn one: a thinking-only assistant message, a tool round,
        // and a final answer, all under one binding.
        let session = Session::bind(&owner, scope, &[]).unwrap();
        let mut first = request(&system, &tools, "first");
        session.prepend(&mut first).unwrap();
        first["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":[thinking.clone(), redacted.clone()]}),
            json!({"role":"user","content":[{"type":"text","text":"more"}]}),
            json!({"role":"assistant","content":[thinking.clone(), call.clone()]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"read-1","content":"OUTLINE"}]}),
        ]);
        session
            .record(&first, vec![thinking.clone(), text.clone()], true)
            .unwrap();
        session.finish(&history).unwrap();
        // (1) The binding is stored and survives a rebind.
        let saved: Saved =
            serde_json::from_slice(&crate::library_fs::read(document_path(scope)).unwrap())
                .unwrap();
        assert_eq!(saved.binding, Some(binding(&first).unwrap()));
        let recorded = saved.messages.clone();
        // (2) Same system and tools: byte-identical replay, thinking included.
        let same = Session::bind(&owner, scope, &history).unwrap();
        let mut next = request(&system, &tools, "next");
        same.prepend(&mut next).unwrap();
        let replayed = next["messages"].as_array().unwrap();
        assert_eq!(&replayed[..recorded.len()], recorded.as_slice());
        assert_eq!(replayed.len(), recorded.len() + 1);
        // (3) A changed system, and separately changed tools: no thinking.
        let stripped = vec![
            recorded[0].clone(),
            recorded[2].clone(),
            json!({"role":"assistant","content":[call.clone()]}),
            recorded[4].clone(),
            json!({"role":"assistant","content":[text.clone()]}),
        ];
        let changed_system = json!([{"type":"text","text":"stable, with a new source"}]);
        let changed_tools = json!([{"name":"get_outline"},{"name":"read_element"}]);
        for (system, tools) in [(&changed_system, &tools), (&system, &changed_tools)] {
            write(&document_path(scope), &saved).unwrap();
            let rebound = Session::bind(&owner, scope, &history).unwrap();
            let mut next = request(system, tools, "next");
            rebound.prepend(&mut next).unwrap();
            let messages = next["messages"].as_array().unwrap();
            assert_eq!(&messages[..stripped.len()], stripped.as_slice());
            assert_eq!(messages[stripped.len()]["content"][0]["text"], "next");
            assert_eq!(messages.len(), stripped.len() + 1);
            assert!(!next.to_string().contains("thinking"));
        }
        // (4) A journal written before the binding existed replays no thinking.
        let mut legacy = saved.clone();
        legacy.binding = None;
        write(&document_path(scope), &legacy).unwrap();
        assert!(
            !String::from_utf8(crate::library_fs::read(document_path(scope)).unwrap())
                .unwrap()
                .contains("\"binding\"")
        );
        let rebound = Session::bind(&owner, scope, &history).unwrap();
        let mut next = request(&system, &tools, "next");
        rebound.prepend(&mut next).unwrap();
        assert_eq!(
            &next["messages"].as_array().unwrap()[..stripped.len()],
            stripped.as_slice()
        );
        // (5) Within a turn, a continuation under the same binding keeps the
        // acknowledged thinking of its own tool call.
        let within = Session::bind(&owner, scope, &[]).unwrap();
        let mut opening = request(&system, &tools, "work");
        within.prepend(&mut opening).unwrap();
        within
            .record(&opening, vec![thinking.clone(), call.clone()], false)
            .unwrap();
        let mut continuation = request(&system, &tools, "work");
        continuation["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":[call.clone()]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"read-1","content":"OUTLINE"}]}),
        ]);
        within.prepend(&mut continuation).unwrap();
        let messages = continuation["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"], json!([thinking, call]));
    }

    #[test]
    fn ut_pap_478_anthropic_bounded_history_keeps_whole_entries() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: a recall-tool count limit discards early small turns,
        // or a large retained document-tool result blocks an ordinary follow-up.
        let directory = tempfile::tempdir().unwrap();
        let scope = crate::llm::ConversationScope {
            profile_dir: directory.path(),
            document_id: "a",
        };
        let mut history = Vec::new();
        for i in 0..60 {
            history.extend([
                ToolMessage::User(format!("question-{i}")),
                ToolMessage::Assistant(format!("answer-{i}")),
            ]);
        }
        assert_eq!(canonical(&history).unwrap().len(), 120);
        let session = Session::bind(&client(), scope, &history).unwrap();
        let body = json!({"messages":[{"role":"user","content":[{"type":"text","text":"old".repeat(MAX_REPLAY_BYTES)}]}]});
        session
            .record(&body, vec![json!({"type":"text","text":"answer-59"})], true)
            .unwrap();
        session.finish(&history).unwrap();
        let reopened = Session::bind(&client(), scope, &history).unwrap();
        assert_eq!(reopened.prefix[0], body["messages"][0]);
        assert_eq!(reopened.prefix[1]["content"][0]["text"], "answer-59");
        history.insert(0, ToolMessage::User("x".repeat(MAX_REPLAY_BYTES)));
        let bounded = canonical(&history).unwrap();
        assert_eq!(bounded.len(), 121);
        assert_eq!(
            bounded[0]["content"][0]["text"],
            "x".repeat(MAX_REPLAY_BYTES)
        );
        assert!(serde_json::to_vec(&bounded).unwrap().len() > MAX_REPLAY_BYTES);
        assert!(canonical(&[]).unwrap().is_empty());
    }
}
use super::{project_messages, AnthropicClient, LlmError, ToolMessage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[cfg(test)]
const MAX_REPLAY_BYTES: usize = 128 * 1024;

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    version: u8,
    endpoint: String,
    account: String,
    model: String,
    history_digest: String,
    messages: Vec<Value>,
    incomplete: bool,
    /// Digest of the top-level `system` and `tools` the recorded output was
    /// produced under (issue #1617); absent in journals written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<String>,
}

/// Covered projected-message count, acknowledged native messages, and the
/// `system`/`tools` binding they were produced under.
type Exchange = (usize, Vec<Value>, Option<String>);

pub(super) struct Session {
    path: PathBuf,
    prefix: Vec<Value>,
    prefix_binding: Option<String>,
    saved: Mutex<Saved>,
    complete: Mutex<bool>,
    exchange: Mutex<Option<Exchange>>,
    prepared_count: Mutex<usize>,
}

pub(crate) fn document_path(scope: crate::llm::ConversationScope<'_>) -> PathBuf {
    scope
        .profile_dir
        .join("anthropic-context")
        .join(format!("{}.json", scope.document_id))
}

struct TurnLease {
    _document: tokio::sync::OwnedMutexGuard<()>,
}
impl crate::llm::ConversationLease for TurnLease {}

pub(crate) async fn turn_lease(
    scope: crate::llm::ConversationScope<'_>,
) -> Box<dyn crate::llm::ConversationLease> {
    type Locks = Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let lock = {
        let mut locks = LOCKS.get_or_init(Default::default).lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() != 0);
        let path = document_path(scope);
        let lock = locks.get(&path).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(path, Arc::downgrade(&lock));
        lock
    };
    Box::new(TurnLease {
        _document: lock.lock_owned().await,
    })
}

fn error(e: impl std::fmt::Display) -> LlmError {
    LlmError::Protocol(format!("Anthropic conversation: {e}"))
}

fn digest(history: &[ToolMessage]) -> Result<String, LlmError> {
    let (_, messages) = project_messages(history.to_vec(), false)?;
    Ok(crate::ledger::content_hash(
        &serde_json::to_vec(&messages).map_err(error)?,
    ))
}

/// REQ-PAP-273 / DET-PAP-269 (issue #1617): Claude binds each thinking block's
/// signature to the request's `system`, `tools` and earlier messages.
fn binding(body: &Value) -> Result<String, LlmError> {
    let bound = json!({"system": body["system"], "tools": body["tools"]});
    Ok(crate::ledger::content_hash(
        &serde_json::to_vec(&bound).map_err(error)?,
    ))
}

/// Earlier native turns without the thinking a changed `system`/`tools` would
/// make Claude reject; every other block and message keeps its order.
fn without_thinking(messages: Vec<Value>) -> Vec<Value> {
    messages
        .into_iter()
        .filter_map(|mut message| {
            if message["role"] != "assistant" {
                return Some(message);
            }
            let blocks = message["content"].as_array_mut()?;
            blocks.retain(|block| {
                block["type"] != "thinking" && block["type"] != "redacted_thinking"
            });
            (!blocks.is_empty()).then_some(message)
        })
        .collect()
}

fn canonical(history: &[ToolMessage]) -> Result<Vec<Value>, LlmError> {
    let mut retained = Vec::new();
    for message in history.iter().rev() {
        let item = match message {
            ToolMessage::User(text) => {
                json!({"role":"user","content":[{"type":"text","text":text}]})
            }
            ToolMessage::Assistant(text) => {
                json!({"role":"assistant","content":[{"type":"text","text":text}]})
            }
            _ => continue,
        };
        retained.push(item);
    }
    retained.reverse();
    // Messages history must begin with a user, never a detached answer.
    while retained.first().is_some_and(|item| item["role"] != "user") {
        retained.remove(0);
    }
    Ok(retained)
}

fn write(path: &Path, saved: &Saved) -> Result<(), LlmError> {
    let directory = path.parent().ok_or_else(|| error("missing parent"))?;
    crate::library_fs::create_dir_all(directory).map_err(error)?;
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(error)?;
    let temporary = directory.join(format!(".{}.tmp", crate::ledger::content_hash(&nonce)));
    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary)?;
        file.write_all(&serde_json::to_vec(saved)?)?;
        file.sync_all()?;
        crate::library_fs::rename(&temporary, path)?;
        crate::library_fs::sync_path(directory)
    })();
    if result.is_err() {
        let _ = crate::library_fs::remove_file(&temporary);
    }
    result.map_err(error)
}

impl Session {
    pub(super) fn bind(
        client: &AnthropicClient,
        scope: crate::llm::ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Self, LlmError> {
        let path = document_path(scope);
        let history_digest = digest(history)?;
        let account = crate::ledger::content_hash(client.api_key.as_bytes());
        let endpoint = match client.inference_geo.as_deref() {
            Some(geo) => format!("{}#geo={geo}", client.base_url.trim_end_matches('/')),
            None => client.base_url.trim_end_matches('/').to_owned(),
        };
        let old: Option<Saved> = match crate::library_fs::read(&path) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(error)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(error(e)),
        };
        let (prefix, prefix_binding) = match old {
            Some(saved)
                if saved.version == 1
                    && saved.endpoint == endpoint
                    && saved.account == account
                    && saved.model == client.model
                    && saved.history_digest == history_digest
                    && !saved.incomplete =>
            {
                (saved.messages, saved.binding)
            }
            _ => (canonical(history)?, None),
        };
        let saved = Saved {
            version: 1,
            endpoint,
            account,
            model: client.model.clone(),
            history_digest,
            messages: prefix.clone(),
            incomplete: true,
            binding: prefix_binding.clone(),
        };
        write(&path, &saved)?;
        Ok(Self {
            path,
            prefix,
            prefix_binding,
            saved: Mutex::new(saved),
            complete: Mutex::new(false),
            exchange: Mutex::new(None),
            prepared_count: Mutex::new(0),
        })
    }

    pub(super) fn prepend(&self, body: &mut Value) -> Result<(), LlmError> {
        let bound = binding(body)?;
        let current = body["messages"].as_array().expect("projected messages");
        *self.prepared_count.lock().unwrap() = current.len();
        // A base produced under another (or an unrecorded) system/tool set must
        // not replay thinking: Claude rejects its signature (issue #1617).
        let base = |messages: &Vec<Value>, recorded: &Option<String>| {
            if recorded.as_deref() == Some(bound.as_str()) {
                messages.clone()
            } else {
                without_thinking(messages.clone())
            }
        };
        let messages = if let Some((covered, acknowledged, recorded)) = self
            .exchange
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(count, _, _)| *count <= current.len())
        {
            let mut messages = base(acknowledged, recorded);
            let mut delta = &current[*covered..];
            // The exact native output already includes this assistant turn,
            // including server-tool pause content absent from generic metadata.
            if delta
                .first()
                .is_some_and(|message| message["role"] == "assistant")
            {
                delta = &delta[1..];
            }
            messages.extend(delta.iter().cloned());
            messages
        } else {
            let mut messages = base(&self.prefix, &self.prefix_binding);
            messages.extend(current.iter().cloned());
            messages
        };
        *self.complete.lock().unwrap() = false;
        let mut saved = self.saved.lock().unwrap();
        saved.incomplete = true;
        write(&self.path, &saved)?;
        body["messages"] = Value::Array(messages);
        Ok(())
    }

    pub(super) fn record(
        &self,
        body: &Value,
        content: Vec<Value>,
        complete: bool,
    ) -> Result<(), LlmError> {
        let mut saved = self.saved.lock().unwrap();
        saved.messages = body["messages"]
            .as_array()
            .ok_or_else(|| error("missing messages"))?
            .clone();
        saved
            .messages
            .push(json!({"role":"assistant","content":content}));
        saved.incomplete = true;
        saved.binding = Some(binding(body)?);
        write(&self.path, &saved)?;
        *self.exchange.lock().unwrap() = Some((
            *self.prepared_count.lock().unwrap(),
            saved.messages.clone(),
            saved.binding.clone(),
        ));
        *self.complete.lock().unwrap() = complete;
        Ok(())
    }

    pub(super) fn finish(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        if !*self.complete.lock().unwrap()
            || !matches!(history.last(), Some(ToolMessage::Assistant(_)))
        {
            return Ok(());
        }
        let mut saved = self.saved.lock().unwrap();
        saved.history_digest = digest(history)?;
        saved.incomplete = false;
        write(&self.path, &saved)
    }
}

#[cfg(test)]
mod endpoint_binding_tests {
    use super::*;
    use crate::llm::{ConversationScope, ToolMessage};

    #[test]
    fn ut_pap_1241_anthropic_session_binds_inference_geo() {
        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1241
        // COUNTEREXAMPLE: switching Anthropic between Global and US reuses
        // the saved session journal across incompatible inference geographies.
        let dir = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: dir.path(),
            document_id: "doc-geo",
        };
        let global = AnthropicClient {
            session: None,
            base_url: "https://fixture.invalid".into(),
            inference_geo: None,
            api_key: "secret-test".into(),
            model: "claude-sonnet-4-6".into(),
            effort: None,
            max_tokens: 4096,
            adaptive_thinking: true,
            web_search: false,
            http: super::super::http_client(),
        };
        let history = vec![
            ToolMessage::User("hello".into()),
            ToolMessage::Assistant("hi".into()),
        ];
        let s1 = Session::bind(&global, scope, &history).unwrap();
        let mut body = json!({"system":[],"tools":[],"messages":[]});
        s1.prepend(&mut body).unwrap();
        s1.record(
            &body,
            vec![
                json!({"type":"thinking","thinking":"t","signature":"sig-global"}),
                json!({"type":"text","text":"hi"}),
            ],
            true,
        )
        .unwrap();
        s1.finish(&history).unwrap();

        let saved_global: Saved =
            serde_json::from_slice(&crate::library_fs::read(document_path(scope)).unwrap())
                .unwrap();
        assert_eq!(saved_global.endpoint, "https://fixture.invalid");

        let us = AnthropicClient {
            inference_geo: Some("us".into()),
            ..global
        };
        let s2 = Session::bind(&us, scope, &history).unwrap();
        assert_ne!(s2.saved.lock().unwrap().endpoint, saved_global.endpoint);
        assert_eq!(
            s2.saved.lock().unwrap().endpoint,
            "https://fixture.invalid#geo=us"
        );
        // The incompatible Global thinking block must not carry into US replay.
        assert!(!serde_json::to_string(&s2.prefix)
            .unwrap()
            .contains("sig-global"));
    }
}
