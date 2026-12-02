//! Moonshot-owned local conversation replay (REQ-PAP-273 / DET-PAP-269).
//! Kimi exposes no retained conversation handle, so the visible dialog is
//! persisted here, with each answer's `reasoning_content` beside it: K3 keeps
//! its thinking only when the complete assistant message comes back on the
//! next turn (issue #924). Tool steps and files are never persisted.

use super::MoonshotClient;
use crate::llm::{ConversationScope, LlmError, ToolMessage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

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
    /// The final assistant message of the turn in progress, as Kimi sent it.
    answer: Mutex<Option<Value>>,
}

pub(super) fn document_path(scope: ConversationScope<'_>) -> PathBuf {
    scope
        .profile_dir
        .join("moonshot-context")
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
    LlmError::Protocol(format!("Moonshot conversation: {value}"))
}

fn canonical(history: &[ToolMessage]) -> Result<Vec<Value>, LlmError> {
    let mut retained = Vec::new();
    for message in history.iter().rev() {
        let item = match message {
            ToolMessage::User(text) => json!({"role":"user","content":text}),
            ToolMessage::Assistant(text) => json!({"role":"assistant","content":text}),
            _ => continue,
        };
        retained.push(item);
    }
    retained.reverse();
    while retained.first().is_some_and(|item| item["role"] != "user") {
        retained.remove(0);
    }
    Ok(retained)
}

fn digest(history: &[ToolMessage]) -> Result<String, LlmError> {
    Ok(crate::ledger::content_hash(
        &serde_json::to_vec(&canonical(history)?).map_err(error)?,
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
        client: &MoonshotClient,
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
                    && !saved.incomplete =>
            {
                saved.messages
            }
            _ => canonical(history)?,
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
            answer: Mutex::new(None),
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

    /// Issue #924 / DET-PAP-269: keep the final answer exactly as Kimi sent
    /// it, so `finish` can store its `reasoning_content` with the visible text.
    pub(super) fn record_answer(&self, message: &Value) {
        if message.get("tool_calls").is_none() {
            *self.answer.lock().unwrap() = Some(message.clone());
        }
    }

    pub(super) fn finish(&self, history: &[ToolMessage]) -> Result<(), LlmError> {
        if !matches!(history.last(), Some(ToolMessage::Assistant(_))) {
            return Ok(());
        }
        let mut messages = canonical(history)?;
        // Earlier turns keep the reasoning they were saved with, wherever the
        // visible dialog is unchanged; the newest answer takes the reasoning
        // Kimi sent with exactly that text.
        let same = |a: &Value, b: &Value| a["role"] == b["role"] && a["content"] == b["content"];
        for (message, kept) in messages.iter_mut().zip(self.prefix.iter()) {
            if same(message, kept) {
                *message = kept.clone();
            }
        }
        if let (Some(answer), Some(last)) =
            (self.answer.lock().unwrap().take(), messages.last_mut())
        {
            if last["content"] == answer["content"] {
                if let Some(reasoning) = answer
                    .get("reasoning_content")
                    .filter(|value| value.is_string())
                {
                    last["reasoning_content"] = reasoning.clone();
                }
            }
        }
        let mut saved = self.saved.lock().unwrap();
        saved.history_digest = digest(history)?;
        saved.messages = messages;
        saved.incomplete = false;
        write(&self.path, &saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> MoonshotClient {
        MoonshotClient::new(
            "https://moonshot.example".into(),
            "kimi-k3".into(),
            "account-a".into(),
        )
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
                assert_eq!(item["content"], *expected, "entry {index}");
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
    fn ut_pap_764_kimi_answers_come_back_with_their_reasoning() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-764
        // COUNTEREXAMPLE: the pre-#924 session saves `{"role":"assistant",
        // "content":text}` only, so the next K3 request replays the earlier
        // answer without the `reasoning_content` K3 requires back.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-a",
        };
        let mut history = vec![ToolMessage::User("first".into())];
        let session = Session::bind(&client(), scope, &history).unwrap();
        // A tool step is never what is kept; the final answer is.
        session.record_answer(&json!({"role":"assistant","content":null,"reasoning_content":"tool step","tool_calls":[]}));
        session.record_answer(
            &json!({"role":"assistant","content":"answer one","reasoning_content":"thought one"}),
        );
        history.push(ToolMessage::Assistant("answer one".into()));
        session.finish(&history).unwrap();

        let second = Session::bind(&client(), scope, &history).unwrap();
        let mut request = vec![json!({"role":"user","content":"second"})];
        second.prepend(&mut request).unwrap();
        assert_eq!(
            request,
            vec![
                json!({"role":"user","content":"first"}),
                json!({"role":"assistant","content":"answer one","reasoning_content":"thought one"}),
                json!({"role":"user","content":"second"}),
            ],
            "the complete earlier assistant message comes back"
        );
        // The second turn's answer keeps its own reasoning, the first keeps its.
        second.record_answer(
            &json!({"role":"assistant","content":"answer two","reasoning_content":"thought two"}),
        );
        history.extend([
            ToolMessage::User("second".into()),
            ToolMessage::Assistant("answer two".into()),
        ]);
        second.finish(&history).unwrap();
        let third = Session::bind(&client(), scope, &history).unwrap();
        assert_eq!(third.prefix[1]["reasoning_content"], "thought one");
        assert_eq!(third.prefix[3]["reasoning_content"], "thought two");
        assert!(!serde_json::to_string(&third.prefix)
            .unwrap()
            .contains("tool step"));

        // An answer whose visible text is not what history holds keeps no
        // reasoning: the thinking belongs to the text Kimi sent.
        third.record_answer(
            &json!({"role":"assistant","content":"other text","reasoning_content":"stray"}),
        );
        history.extend([
            ToolMessage::User("third".into()),
            ToolMessage::Assistant("answer three".into()),
        ]);
        third.finish(&history).unwrap();
        let fourth = Session::bind(&client(), scope, &history).unwrap();
        assert_eq!(
            fourth.prefix[5],
            json!({"role":"assistant","content":"answer three"})
        );
        assert_eq!(fourth.prefix[1]["reasoning_content"], "thought one");
    }

    #[test]
    fn ut_pap_478_moonshot_replays_complete_visible_history_per_document() {
        // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
        // COUNTEREXAMPLE: Kimi loses the earlier visible exchange after a
        // relaunch, shares it with another document, or persists private tool state.
        let root = tempfile::tempdir().unwrap();
        let scope = ConversationScope {
            profile_dir: root.path(),
            document_id: "document-a",
        };
        let history = vec![
            ToolMessage::User("first".into()),
            ToolMessage::Assistant("remembered".into()),
        ];
        let session = Session::bind(&client(), scope, &history).unwrap();
        let mut request = vec![
            json!({"role":"system","content":"tools only"}),
            json!({"role":"user","content":"second"}),
        ];
        session.prepend(&mut request).unwrap();
        assert_eq!(
            request,
            vec![
                json!({"role":"system","content":"tools only"}),
                json!({"role":"user","content":"first"}),
                json!({"role":"assistant","content":"remembered"}),
                json!({"role":"user","content":"second"}),
            ]
        );
        let mut complete = history.clone();
        complete.extend([
            ToolMessage::User("second".into()),
            ToolMessage::Assistant("still here".into()),
        ]);
        session.finish(&complete).unwrap();

        let relaunched = Session::bind(&client(), scope, &complete).unwrap();
        let mut next = vec![json!({"role":"user","content":"third"})];
        relaunched.prepend(&mut next).unwrap();
        assert_eq!(next.len(), 5);
        assert_eq!(next[0]["content"], "first");
        assert_eq!(next[3]["content"], "still here");
        assert_eq!(next[4]["content"], "third");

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

        let saved: Value =
            serde_json::from_slice(&crate::library_fs::read(document_path(scope)).unwrap())
                .unwrap();
        assert!(!saved.to_string().contains("tools only"));
        assert!(!saved.to_string().contains("private"));
    }
}
