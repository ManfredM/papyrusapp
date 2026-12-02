//! Local-writing privacy consent gate for cloud illustration generation
//! (REQ-PAP-439 / DET-PAP-455, issue #1895).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IllustrationConsentDecision {
    Once,
    Chat,
    Deny,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IllustrationConsentPrompt {
    pub request_id: String,
    pub writing_model_label: String,
    pub provider: String,
    pub prompt_preview: String,
    pub reference_count: usize,
}

struct PendingConsent {
    document_id: String,
    turn_id: String,
    sender: oneshot::Sender<IllustrationConsentDecision>,
}

/// Coordinates explicit user approval before a local writing session sends
/// an illustration prompt or reference image bytes to Google Gemini.
pub struct IllustrationConsentStore {
    pending: Mutex<HashMap<String, PendingConsent>>,
    chat_approved: Mutex<HashSet<String>>,
}

impl Default for IllustrationConsentStore {
    fn default() -> Self {
        Self::new()
    }
}

impl IllustrationConsentStore {
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            chat_approved: Mutex::new(HashSet::new()),
        }
    }

    pub fn preapproved(&self, document_id: &str) -> bool {
        self.chat_approved
            .lock()
            .expect("illustration consent chat lock")
            .contains(document_id)
    }

    pub fn begin_consent(
        &self,
        document_id: &str,
        turn_id: &str,
        writing_model_label: &str,
        provider: &str,
        prompt: &str,
        reference_count: usize,
    ) -> (
        IllustrationConsentPrompt,
        oneshot::Receiver<IllustrationConsentDecision>,
    ) {
        let request_id = crate::document_screenshot::new_request_id();
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .expect("illustration consent pending lock")
            .insert(
                request_id.clone(),
                PendingConsent {
                    document_id: document_id.to_owned(),
                    turn_id: turn_id.to_owned(),
                    sender,
                },
            );
        let preview: String = prompt.trim().chars().take(180).collect();
        let prompt_preview = if prompt.trim().chars().count() > 180 {
            format!("{preview}…")
        } else {
            preview
        };
        (
            IllustrationConsentPrompt {
                request_id,
                writing_model_label: writing_model_label.to_owned(),
                provider: provider.to_owned(),
                prompt_preview,
                reference_count,
            },
            receiver,
        )
    }

    pub fn decide_consent(
        &self,
        document_id: &str,
        request_id: &str,
        decision: IllustrationConsentDecision,
    ) -> Result<(), String> {
        let pending = {
            let mut map = self
                .pending
                .lock()
                .expect("illustration consent pending lock");
            let matches_doc = map
                .get(request_id)
                .is_some_and(|entry| entry.document_id == document_id);
            if !matches_doc {
                return Err("illustration consent request is no longer pending".into());
            }
            map.remove(request_id)
        };
        let Some(pending) = pending else {
            return Err("illustration consent request is no longer pending".into());
        };
        if decision == IllustrationConsentDecision::Chat {
            self.chat_approved
                .lock()
                .expect("illustration consent chat lock")
                .insert(document_id.to_owned());
        }
        let _ = pending.sender.send(decision);
        Ok(())
    }

    pub fn revoke_document(&self, document_id: &str) {
        self.chat_approved
            .lock()
            .expect("illustration consent chat lock")
            .remove(document_id);
    }

    pub fn finish_turn(&self, turn_id: &str) {
        let mut map = self
            .pending
            .lock()
            .expect("illustration consent pending lock");
        let matching: Vec<String> = map
            .iter()
            .filter(|(_, entry)| entry.turn_id == turn_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in matching {
            if let Some(entry) = map.remove(&id) {
                let _ = entry.sender.send(IllustrationConsentDecision::Deny);
            }
        }
    }
}

/// True when the active writing model runs locally on this machine and must
/// not silently send illustration requests to a cloud service.
pub fn is_local_writing_provider(provider: &str) -> bool {
    crate::config::serving_origin(provider).is_some_and(|origin| origin.local)
}
