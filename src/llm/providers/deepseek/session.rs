//! DeepSeek-owned local conversation replay (REQ-PAP-334 / DET-PAP-330).
//! Visible dialog is always reconstructed; complete checkpoints also keep
//! assistant `reasoning_content` so a later tools request can replay CoT.

use super::DeepSeekClient;
use crate::llm::{ConversationScope, LlmError, ToolMessage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

const MAX_REPLAY_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Saved {
    version: u32,
    endpoint: String,
    account: String,
    model: String,
    history_digest: String,
    messages: Vec<Value>,
    incomplete: bool,
}

pub(super) struct Session {
    path: PathBuf,
    prefix: Vec<Value>,
    saved: Mutex<Saved>,
    canonical_prefix: Vec<Value>,
    pending: Mutex<Option<NativeCandidate>>,
}

struct NativeCandidate {
    messages: Vec<Value>,
    visible: Vec<Value>,
}

pub(super) fn document_path(scope: ConversationScope<'_>) -> PathBuf {
    scope
        .profile_dir
        .join("deepseek-context")
        .join(format!("{}.json", scope.document_id))
}

struct TurnLease {
    _document: tokio::sync::OwnedMutexGuard<()>,
}
impl crate::llm::ConversationLease for TurnLease {}

pub(super) async fn turn_lease(
    scope: ConversationScope<'_>,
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

fn error(value: impl std::fmt::Display) -> LlmError {
    LlmError::Protocol(format!("DeepSeek conversation: {value}"))
}

/// Visible user/assistant prose used to fingerprint the dialog and to rebuild
/// after an incomplete turn. Tool-bearing CoT is never part of this digest.
fn visible(history: &[ToolMessage]) -> Result<Vec<Value>, LlmError> {
    bounded(history, false)
}

/// Native messages retained for a complete checkpoint, including assistant
/// `reasoning_content` on tool-bearing turns (DET-PAP-330).
fn native(history: &[ToolMessage]) -> Result<Vec<Value>, LlmError> {
    bounded(history, true)
}

fn message_value(message: &ToolMessage, include_private: bool) -> Option<Value> {
    match message {
        ToolMessage::User(text) => Some(json!({"role":"user","content":text})),
        ToolMessage::Assistant(text) => Some(json!({"role":"assistant","content":text})),
        ToolMessage::AssistantToolCalls(calls) if include_private => {
            calls.first().and_then(|call| call.meta.clone())
        }
        ToolMessage::ToolResult {
            call_id, content, ..
        }
        | ToolMessage::FileResult {
            call_id, content, ..
        } if include_private => {
            Some(json!({"role":"tool","tool_call_id":call_id,"content":content}))
        }
        _ => None,
    }
}

fn bounded(history: &[ToolMessage], include_private: bool) -> Result<Vec<Value>, LlmError> {
    let messages: Vec<_> = history
        .iter()
        .filter_map(|message| message_value(message, include_private))
        .collect();
    bounded_values(&messages)
}

// Retain the same recent user-led byte boundary as canonical reconstruction.
// Native tool/result/CoT fields remain exact; partial leading exchanges are omitted.
fn bounded_values(history: &[Value]) -> Result<Vec<Value>, LlmError> {
    let mut retained = Vec::new();
    let mut bytes = 2usize;
    for message in history.iter().rev() {
        let size = serde_json::to_vec(message).map_err(error)?.len() + 1;
        if bytes + size > MAX_REPLAY_BYTES {
            break;
        }
        bytes += size;
        retained.push(message.clone());
    }
    retained.reverse();
    while retained
        .first()
        .is_some_and(|message| message["role"] != "user")
    {
        retained.remove(0);
    }
    Ok(retained)
}

fn digest(history: &[ToolMessage]) -> Result<String, LlmError> {
    Ok(crate::ledger::content_hash(
        &serde_json::to_vec(&visible(history)?).map_err(error)?,
    ))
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
        client: &DeepSeekClient,
        scope: ConversationScope<'_>,
        history: &[ToolMessage],
    ) -> Result<Self, LlmError> {
        let path = document_path(scope);
        let history_digest = digest(history)?;
        let endpoint = client.base_url.trim_end_matches('/').to_owned();
        let account = crate::ledger::content_hash(client.api_key.as_bytes());
        let old: Option<Saved> = match crate::library_fs::read(&path) {
            Ok(bytes) => Some(serde_json::from_slice(&bytes).map_err(error)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(error(e)),
        };
        let prefix = match old {
            Some(saved)
                if saved.version == 1
                    && saved.endpoint == endpoint
                    && saved.account == account
                    && saved.model == client.model
                    && saved.history_digest == history_digest
                    && !saved.incomplete
                    && serde_json::to_vec(&saved.messages).map_err(error)?.len()
                        <= MAX_REPLAY_BYTES =>
            {
                saved.messages
            }
            _ => visible(history)?,
        };
        let saved = Saved {
            version: 1,
            endpoint,
            account,
            model: client.model.clone(),
            history_digest,
            messages: prefix.clone(),
            incomplete: true,
        };
        write(&path, &saved)?;
        Ok(Self {
            path,
            prefix,
            saved: Mutex::new(saved),
            canonical_prefix: visible(history)?,
            pending: Mutex::new(None),
        })
    }

    pub(super) fn prepend(&self, messages: &mut Vec<Value>) -> Result<(), LlmError> {
        let first_non_system = messages
            .iter()
            .position(|message| message["role"] != "system")
            .unwrap_or(messages.len());
        let mut combined = messages[..first_non_system].to_vec();
        combined.extend(self.prefix.iter().cloned());
        combined.extend(messages[first_non_system..].iter().cloned());
        *messages = combined;
        let mut saved = self.saved.lock().unwrap();
        saved.incomplete = true;
        write(&self.path, &saved)
    }

    // REQ-PAP-273 / REQ-PAP-334, DET-PAP-330: preserve actual provider
    // exchanges when the recorder later supplies only canonical visible history.
    pub(super) fn record_response(
        &self,
        history: &[ToolMessage],
        response: &Value,
    ) -> Result<(), LlmError> {
        let mut pending = self.pending.lock().unwrap();
        *pending = None;
        if response["tool_calls"]
            .as_array()
            .is_some_and(|calls| !calls.is_empty())
        {
            return Ok(());
        }
        let Some(reply) = response["content"].as_str() else {
            return Ok(());
        };
        let Some(user) = history.iter().find_map(|message| match message {
            ToolMessage::User(text) => Some(text),
            _ => None,
        }) else {
            return Ok(());
        };
        let mut messages = self.prefix.clone();
        messages.extend(
            history
                .iter()
                .filter_map(|message| message_value(message, true)),
        );
        messages.push(response.clone());
        let mut canonical = self.canonical_prefix.clone();
        canonical.push(json!({"role":"user","content":user}));
        canonical.push(json!({"role":"assistant","content":reply}));
        *pending = Some(NativeCandidate {
            messages: bounded_values(&messages)?,
            visible: bounded_values(&canonical)?,
        });
        Ok(())
    }

    pub(super) fn finish(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        if !matches!(history.last(), Some(ToolMessage::Assistant(_))) {
            return Ok(());
        }
        let mut saved = self.saved.lock().unwrap();
        saved.history_digest = digest(history)?;
        let canonical = visible(history)?;
        saved.messages = self
            .pending
            .lock()
            .unwrap()
            .take()
            .filter(|candidate| candidate.visible == canonical && !candidate.messages.is_empty())
            .map(|candidate| candidate.messages)
            .unwrap_or(native(history)?);
        saved.incomplete = false;
        write(&self.path, &saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolCall;

    fn client() -> DeepSeekClient {
        DeepSeekClient::new(
            "https://api.deepseek.com".into(),
            "deepseek-flash".into(),
            "account-a".into(),
        )
    }

    fn tool_history(reasoning: &str) -> Vec<ToolMessage> {
        let assistant = json!({
            "role": "assistant",
            "content": null,
            "reasoning_content": reasoning,
            "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "read", "arguments": "{}"}
            }]
        });
        vec![
            ToolMessage::User("first".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({}),
                meta: Some(assistant),
            }]),
            ToolMessage::ToolResult {
                call_id: "c1".into(),
                name: "read".into(),
                content: "ok".into(),
            },
            ToolMessage::Assistant("remembered".into()),
        ]
    }

    #[test]
    fn ut_pap_604_native_bound_retains_exact_user_led_exchanges_or_reconstructs() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-604
        // COUNTEREXAMPLE: truncating a native turn preserves old user prose
        // plus a new completion without its newest user or leaves orphan results.
        let current = vec![
            json!({"role":"user","content":"current"}),
            json!({"role":"assistant","content":null,"reasoning_content":"cot","tool_calls":[{"id":"c","type":"function","function":{"name":"read","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":"c","content":"exact result"}),
            json!({"role":"assistant","content":"done","reasoning_content":"final cot"}),
        ];
        assert_eq!(bounded_values(&[]).unwrap(), Vec::<Value>::new());
        let mut history = vec![
            json!({"role":"user","content":"old".repeat(MAX_REPLAY_BYTES)}),
            json!({"role":"assistant","content":"old answer"}),
        ];
        history.extend(current.clone());
        assert_eq!(bounded_values(&history).unwrap(), current);
        let mut orphan =
            vec![json!({"role":"tool","tool_call_id":"orphan","content":"not a complete opening"})];
        orphan.extend(current.clone());
        assert_eq!(bounded_values(&orphan).unwrap(), current);
        let mut huge = current.clone();
        huge[1]["reasoning_content"] = json!("x".repeat(MAX_REPLAY_BYTES));
        assert!(bounded_values(&huge).unwrap().is_empty());
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "bounded",
        };
        let session = Session::bind(
            &client(),
            scope,
            &[
                ToolMessage::User("old".into()),
                ToolMessage::Assistant("old answer".into()),
            ],
        )
        .unwrap();
        let native_turn = vec![
            ToolMessage::User("current".into()),
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "c".into(),
                name: "read".into(),
                arguments: json!({}),
                meta: Some(huge[1].clone()),
            }]),
            ToolMessage::ToolResult {
                call_id: "c".into(),
                name: "read".into(),
                content: "exact result".into(),
            },
        ];
        session.record_response(&native_turn, &current[3]).unwrap();
        let visible = vec![
            ToolMessage::User("old".into()),
            ToolMessage::Assistant("old answer".into()),
            ToolMessage::User("current".into()),
            ToolMessage::Assistant("done".into()),
        ];
        session.finish(&visible).unwrap();
        let rebound = Session::bind(&client(), scope, &visible).unwrap();
        assert_eq!(
            rebound.prefix,
            super::visible(&visible).unwrap(),
            "oversize private candidate reconstructs exact canonical history"
        );
    }

    #[tokio::test]
    async fn ut_pap_604_journal_replays_reasoning_content_and_omits_incomplete_private_state() {
        // CONFORMANCE: REQ-PAP-334 / UT-PAP-604
        // COUNTEREXAMPLE: a later tools request drops CoT, a helper inherits
        // the main journal, interruption leaves an incomplete head that blocks
        // retry, or document deletion retains the journal or remote file id.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-a",
        };
        let history = tool_history("private-cot");
        let session = Session::bind(&client(), scope, &[]).unwrap();
        session.finish(&history).unwrap();

        let relaunched = Session::bind(&client(), scope, &history).unwrap();
        let mut next = vec![
            json!({"role":"system","content":"tools only"}),
            json!({"role":"user","content":"second"}),
        ];
        relaunched.prepend(&mut next).unwrap();
        assert_eq!(next[0]["content"], "tools only");
        assert_eq!(next[1]["content"], "first");
        assert_eq!(
            next[2]["reasoning_content"], "private-cot",
            "a complete checkpoint must replay assistant CoT on the next request"
        );
        assert_eq!(next[2]["tool_calls"][0]["id"], "c1");
        assert_eq!(next[3]["role"], "tool");
        assert_eq!(next.last().unwrap()["content"], "second");

        let other = Session::bind(
            &client(),
            ConversationScope {
                profile_dir: root.path(),
                document_id: "document-b",
            },
            &[],
        )
        .unwrap();
        let mut isolated = vec![json!({"role":"user","content":"private"})];
        other.prepend(&mut isolated).unwrap();
        assert_eq!(isolated.len(), 1);

        let relaunched_after_stop = Session::bind(&client(), scope, &history).unwrap();
        let mut rebuilt = vec![json!({"role":"user","content":"retry"})];
        relaunched_after_stop.prepend(&mut rebuilt).unwrap();
        assert!(
            rebuilt
                .iter()
                .all(|message| message.get("reasoning_content").is_none()
                    && message.get("tool_calls").is_none()),
            "incomplete private replay must be omitted; reconstruct without re-executing tools"
        );
        assert_eq!(rebuilt[0]["content"], "first");
        assert_eq!(rebuilt[1]["content"], "remembered");
        assert_eq!(rebuilt[2]["content"], "retry");

        let mismatched = Session::bind(
            &DeepSeekClient::new(
                "https://api.deepseek.com".into(),
                "deepseek-v4-pro".into(),
                "account-a".into(),
            ),
            scope,
            &history,
        )
        .unwrap();
        let mut reconstructed = vec![json!({"role":"user","content":"other-model"})];
        mismatched.prepend(&mut reconstructed).unwrap();
        assert!(reconstructed
            .iter()
            .all(|message| message.get("reasoning_content").is_none()));

        super::super::application::Policy::delete_document_journal(crate::llm::ConversationKey {
            profile_dir: root.path().to_path_buf(),
            document_id: "document-a".into(),
        })
        .await
        .unwrap();
        assert!(
            !document_path(scope).exists(),
            "document deletion must remove deepseek-context/<id>.json"
        );
    }
}
