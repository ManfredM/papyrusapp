//! Destination-bound consent and durable disclosure for model file input
//! (REQ-PAP-084, DET-PAP-054). File bytes never enter this store.

use crate::library_fs as fs;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::store::{now_rfc3339, valid_id};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UploadConsentDecision {
    Deny,
    File,
    Turn,
    Chat,
}

impl UploadConsentDecision {
    pub fn scope(self) -> &'static str {
        match self {
            Self::Deny => "denied",
            Self::File => "file",
            Self::Turn => "turn",
            Self::Chat => "chat",
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UploadConsentPrompt {
    pub request_id: String,
    pub path: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub model_id: String,
    pub model_label: String,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UploadDisclosure {
    pub id: String,
    pub timestamp: String,
    pub path: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub model_id: String,
    pub model_label: String,
    pub provider: String,
    pub scope: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// DET-PAP-102: the destination ran inside Papyrus, so no bytes travelled.
    /// The record is kept in full; only its wording differs. Defaulted on read
    /// so disclosures written before this field remain loadable.
    #[serde(default)]
    pub local: bool,
}

/// DET-PAP-102: the scope recorded for an in-process hand-off. It is not a
/// consent scope — no transmission approval was applicable — and deliberately
/// does not collide with `UploadConsentDecision::scope()`.
pub const LOCAL_HANDOFF_SCOPE: &str = "local";

/// REQ-PAP-084 / DET-PAP-054 (issue #2371): the scope recorded when
/// `ToolSettings.cloud_uploads.auto_approve` is enabled for a cloud upload.
pub const AUTO_APPROVED_SCOPE: &str = "auto";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
struct ApprovalKey {
    document_id: String,
    destination: String,
    capability_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ChatApproval {
    destination: String,
    capability_fingerprint: String,
}

struct PendingConsent {
    document_id: String,
    turn_id: String,
    key: ApprovalKey,
    sender: oneshot::Sender<UploadConsentDecision>,
}

#[derive(Debug)]
pub enum UploadError {
    InvalidDocument,
    DocumentNotFound,
    ConsentNotFound,
    Io(std::io::Error),
    Corrupt(String),
}

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDocument => f.write_str("invalid document id"),
            Self::DocumentNotFound => f.write_str("document not found"),
            Self::ConsentNotFound => {
                f.write_str("file-upload consent request is no longer pending")
            }
            Self::Io(error) => write!(f, "model upload store error: {error}"),
            Self::Corrupt(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for UploadError {}
impl From<std::io::Error> for UploadError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub struct ModelUploadStore {
    documents_root: PathBuf,
    mutation: Mutex<()>,
    turn_approvals: Mutex<HashSet<(String, ApprovalKey)>>,
    pending: Mutex<HashMap<String, PendingConsent>>,
}

impl ModelUploadStore {
    pub fn new(documents_root: PathBuf) -> Self {
        Self {
            documents_root,
            mutation: Mutex::new(()),
            turn_approvals: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn document_dir(&self, document_id: &str) -> Result<PathBuf, UploadError> {
        if !valid_id(document_id) {
            return Err(UploadError::InvalidDocument);
        }
        crate::local_sources::content_source_dir(&self.documents_root, document_id)
            .ok_or(UploadError::DocumentNotFound)
    }

    fn approvals_path(&self, document_id: &str) -> Result<PathBuf, UploadError> {
        Ok(self
            .document_dir(document_id)?
            .join("model-upload-consents.json"))
    }

    fn disclosures_path(&self, document_id: &str) -> Result<PathBuf, UploadError> {
        Ok(self
            .document_dir(document_id)?
            .join("model-upload-access.json"))
    }

    fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &PathBuf) -> Result<T, UploadError> {
        if !path.exists() {
            return Ok(T::default());
        }
        serde_json::from_slice(&fs::read(path)?)
            .map_err(|error| UploadError::Corrupt(format!("corrupt {}: {error}", path.display())))
    }

    fn write_json<T: Serialize>(path: &PathBuf, value: &T) -> Result<(), UploadError> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|error| {
            UploadError::Corrupt(format!("cannot serialize upload state: {error}"))
        })?;
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, bytes)?;
        fs::rename(temporary, path)?;
        Ok(())
    }

    fn key(document_id: &str, destination: &str, fingerprint: &str) -> ApprovalKey {
        ApprovalKey {
            document_id: document_id.to_string(),
            destination: destination.to_string(),
            capability_fingerprint: fingerprint.to_string(),
        }
    }

    pub fn preapproved_scope(
        &self,
        document_id: &str,
        turn_id: &str,
        destination: &str,
        fingerprint: &str,
    ) -> Result<Option<UploadConsentDecision>, UploadError> {
        let key = Self::key(document_id, destination, fingerprint);
        if self
            .turn_approvals
            .lock()
            .expect("turn approval lock poisoned")
            .contains(&(turn_id.to_string(), key.clone()))
        {
            return Ok(Some(UploadConsentDecision::Turn));
        }
        let approvals: Vec<ChatApproval> = Self::read_json(&self.approvals_path(document_id)?)?;
        Ok(approvals
            .iter()
            .any(|approval| {
                approval.destination == destination
                    && approval.capability_fingerprint == fingerprint
            })
            .then_some(UploadConsentDecision::Chat))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin_consent(
        &self,
        document_id: &str,
        turn_id: &str,
        destination: &str,
        fingerprint: &str,
        path: String,
        name: String,
        mime_type: String,
        size: u64,
        model_id: String,
        model_label: String,
        provider: String,
    ) -> (
        UploadConsentPrompt,
        oneshot::Receiver<UploadConsentDecision>,
    ) {
        let request_id = random_id();
        let (sender, receiver) = oneshot::channel();
        let prompt = UploadConsentPrompt {
            request_id: request_id.clone(),
            path,
            name,
            mime_type,
            size,
            model_id,
            model_label,
            provider,
        };
        self.pending
            .lock()
            .expect("upload consent lock poisoned")
            .insert(
                request_id,
                PendingConsent {
                    document_id: document_id.to_string(),
                    turn_id: turn_id.to_string(),
                    key: Self::key(document_id, destination, fingerprint),
                    sender,
                },
            );
        (prompt, receiver)
    }

    pub fn decide(
        &self,
        document_id: &str,
        request_id: &str,
        decision: UploadConsentDecision,
    ) -> Result<(), UploadError> {
        let mut pending = self.pending.lock().expect("upload consent lock poisoned");
        if pending
            .get(request_id)
            .is_none_or(|request| request.document_id != document_id)
        {
            return Err(UploadError::ConsentNotFound);
        }
        let request = pending.remove(request_id).expect("pending request checked");
        drop(pending);
        match decision {
            UploadConsentDecision::Turn => {
                self.turn_approvals
                    .lock()
                    .expect("turn approval lock poisoned")
                    .insert((request.turn_id.clone(), request.key.clone()));
            }
            UploadConsentDecision::Chat => {
                let _guard = self.mutation.lock().expect("upload mutation lock poisoned");
                let path = self.approvals_path(document_id)?;
                let mut approvals: Vec<ChatApproval> = Self::read_json(&path)?;
                let approval = ChatApproval {
                    destination: request.key.destination.clone(),
                    capability_fingerprint: request.key.capability_fingerprint.clone(),
                };
                if !approvals.contains(&approval) {
                    approvals.push(approval);
                    Self::write_json(&path, &approvals)?;
                }
            }
            UploadConsentDecision::Deny | UploadConsentDecision::File => {}
        }
        request
            .sender
            .send(decision)
            .map_err(|_| UploadError::ConsentNotFound)
    }

    pub fn cancel(&self, request_id: &str) {
        self.pending
            .lock()
            .expect("upload consent lock poisoned")
            .remove(request_id);
    }

    pub fn finish_turn(&self, turn_id: &str) {
        self.turn_approvals
            .lock()
            .expect("turn approval lock poisoned")
            .retain(|(turn, _)| turn != turn_id);
    }

    pub fn revoke_document(&self, document_id: &str) {
        if let Ok(path) = self.approvals_path(document_id) {
            let _guard = self.mutation.lock().expect("upload mutation lock poisoned");
            let _ = Self::write_json(&path, &Vec::<ChatApproval>::new());
        }
        self.turn_approvals
            .lock()
            .expect("turn approval lock poisoned")
            .retain(|(_, key)| key.document_id != document_id);
    }

    pub fn disclosures(&self, document_id: &str) -> Result<Vec<UploadDisclosure>, UploadError> {
        Self::read_json(&self.disclosures_path(document_id)?)
    }

    pub fn append_disclosure(
        &self,
        document_id: &str,
        disclosure: UploadDisclosure,
    ) -> UploadDisclosure {
        let result = (|| {
            let _guard = self.mutation.lock().expect("upload mutation lock poisoned");
            let path = self.disclosures_path(document_id)?;
            let mut values: Vec<UploadDisclosure> = Self::read_json(&path)?;
            values.push(disclosure.clone());
            Self::write_json(&path, &values)?;
            Ok::<_, UploadError>(disclosure.clone())
        })();
        result.unwrap_or(disclosure)
    }

    pub fn update_disclosure(
        &self,
        document_id: &str,
        id: &str,
        status: &str,
        detail: Option<String>,
    ) {
        let _guard = self.mutation.lock().expect("upload mutation lock poisoned");
        let Ok(path) = self.disclosures_path(document_id) else {
            return;
        };
        let Ok(mut values): Result<Vec<UploadDisclosure>, _> = Self::read_json(&path) else {
            return;
        };
        if let Some(value) = values.iter_mut().find(|value| value.id == id) {
            value.status = status.to_string();
            value.detail = detail;
            let _ = Self::write_json(&path, &values);
        }
    }
}

pub fn new_disclosure(
    prompt: &UploadConsentPrompt,
    scope: &str,
    status: &str,
    detail: Option<String>,
) -> UploadDisclosure {
    new_disclosure_for(prompt, scope, status, detail, false)
}

/// DET-PAP-102: as `new_disclosure`, with the destination's locality explicit.
/// Every call site on the upload path states it rather than inheriting a
/// default, because whether bytes left the machine is the one fact this record
/// exists to preserve.
pub fn new_disclosure_for(
    prompt: &UploadConsentPrompt,
    scope: &str,
    status: &str,
    detail: Option<String>,
    local: bool,
) -> UploadDisclosure {
    UploadDisclosure {
        id: random_id(),
        timestamp: now_rfc3339(),
        path: prompt.path.clone(),
        name: prompt.name.clone(),
        mime_type: prompt.mime_type.clone(),
        size: prompt.size,
        model_id: prompt.model_id.clone(),
        model_label: prompt.model_label.clone(),
        provider: prompt.provider.clone(),
        scope: scope.to_string(),
        status: status.to_string(),
        detail,
        local,
    }
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

pub fn new_turn_id() -> String {
    random_id()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, ModelUploadStore, String) {
        let temp = tempfile::tempdir().unwrap();
        let id = "doc-upload-test".to_string();
        let dir = temp.path().join(&id);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("meta.json"), "{}").unwrap();
        let store = ModelUploadStore::new(temp.path().to_path_buf());
        (temp, store, id)
    }

    /// UT-PAP-062: one-file is not cached, turn is ephemeral, chat survives a
    /// restart for the exact destination fingerprint, and disclosures omit bytes.
    #[tokio::test]
    async fn consent_scopes_and_disclosures_are_exact() {
        let (temp, store, doc) = store();
        let (prompt, receiver) = store.begin_consent(
            &doc,
            "turn-1",
            "xai/grok",
            "fp-a",
            "/tmp/a.pdf".into(),
            "a.pdf".into(),
            "application/pdf".into(),
            12,
            "m1".into(),
            "Grok".into(),
            "xai".into(),
        );
        store
            .decide(&doc, &prompt.request_id, UploadConsentDecision::Turn)
            .unwrap();
        assert_eq!(receiver.await.unwrap(), UploadConsentDecision::Turn);
        assert_eq!(
            store
                .preapproved_scope(&doc, "turn-1", "xai/grok", "fp-a")
                .unwrap(),
            Some(UploadConsentDecision::Turn)
        );
        assert_eq!(
            store
                .preapproved_scope(&doc, "turn-2", "xai/grok", "fp-a")
                .unwrap(),
            None
        );
        store.finish_turn("turn-1");
        assert_eq!(
            store
                .preapproved_scope(&doc, "turn-1", "xai/grok", "fp-a")
                .unwrap(),
            None
        );

        let (prompt, receiver) = store.begin_consent(
            &doc,
            "turn-2",
            "gemini/flash",
            "fp-b",
            "/tmp/b.png".into(),
            "b.png".into(),
            "image/png".into(),
            4,
            "m2".into(),
            "Gemini".into(),
            "gemini".into(),
        );
        store
            .decide(&doc, &prompt.request_id, UploadConsentDecision::Chat)
            .unwrap();
        assert_eq!(receiver.await.unwrap(), UploadConsentDecision::Chat);
        let reopened = ModelUploadStore::new(temp.path().to_path_buf());
        assert_eq!(
            reopened
                .preapproved_scope(&doc, "new", "gemini/flash", "fp-b")
                .unwrap(),
            Some(UploadConsentDecision::Chat)
        );
        assert_eq!(
            reopened
                .preapproved_scope(&doc, "new", "gemini/other", "fp-b")
                .unwrap(),
            None
        );
        assert_eq!(
            reopened
                .preapproved_scope(&doc, "new", "gemini/flash", "changed")
                .unwrap(),
            None
        );

        let disclosure =
            reopened.append_disclosure(&doc, new_disclosure(&prompt, "chat", "success", None));
        let raw =
            fs::read_to_string(temp.path().join(&doc).join("model-upload-access.json")).unwrap();
        assert!(raw.contains(&disclosure.id) && !raw.contains("application/pdf"));
        assert!(!raw.contains("base64") && !raw.contains("bytes"));
    }
}
