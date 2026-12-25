//! REQ-PAP-356 / DET-PAP-349: one library owner for the existing conversation harness.
mod session;
#[cfg(test)]
mod tests;
use crate::authoring::persistence::ConversationPersistence;
use crate::document_store::usage::{DocumentUsage, UsageOrigin};
use crate::llm::TokenUsage;
use crate::store::{ChatTurn, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct View {
    pub id: String,
    pub identity_ref: String,
    pub binding_generation: u64,
    pub folder_id: Option<String>,
    pub query: String,
    pub selected_ids: Vec<String>,
    pub model_selection: Option<crate::model_selection::ModelChoice>,
    pub composer_draft: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    arguments: Value,
    result: Value,
    settled: bool,
    staged_id: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    view: View,
    history: Vec<ChatTurn>,
    usage: DocumentUsage,
    operations: BTreeMap<String, Journal>,
}
type NavigationDecision = (u64, tokio::sync::oneshot::Sender<(bool, String)>);
pub struct LibraryConversationStore {
    root: PathBuf,
    identity: String,
    id: String,
    lock: Mutex<()>,
    active: Mutex<Option<u64>>,
    settled: tokio::sync::Notify,
    effects: tokio::sync::Mutex<()>,
    navigation: Mutex<BTreeMap<String, NavigationDecision>>,
}
fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidState(message.into())
}
impl LibraryConversationStore {
    pub(crate) fn new(profile: &std::path::Path, identity: &str) -> Self {
        Self {
            root: profile.join("library-workspaces"),
            identity: identity.into(),
            id: format!("lib-{}", &identity[..identity.len().min(24)]),
            lock: Mutex::new(()),
            active: Mutex::new(None),
            settled: tokio::sync::Notify::new(),
            effects: tokio::sync::Mutex::new(()),
            navigation: Mutex::new(BTreeMap::new()),
        }
    }
    fn require(&self, id: &str) -> Result<Record, StoreError> {
        if id != self.id {
            return Err(StoreError::NotFound);
        }
        let record: Record =
            serde_json::from_slice(&std::fs::read(self.root.join("workspace.json"))?)
                .map_err(|e| StoreError::Corrupt(e.to_string()))?;
        if record.schema != 1
            || record.view.id != self.id
            || record.view.identity_ref != self.identity
        {
            return Err(StoreError::Corrupt(
                "Invalid library conversation owner".into(),
            ));
        }
        Ok(record)
    }
    fn save(&self, record: &Record) -> Result<(), StoreError> {
        crate::identities::atomic_write_owner_only(
            &self.root.join("workspace.json"),
            &serde_json::to_vec(record).map_err(|e| StoreError::Corrupt(e.to_string()))?,
        )?;
        Ok(())
    }
    pub(crate) fn open(&self) -> Result<View, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        if self.active.lock().expect("library turn").is_some() {
            return Err(invalid("Stop the library request before reopening"));
        }
        let mut record = match self.require(&self.id) {
            Ok(record) => record,
            Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Record {
                schema: 1,
                view: View {
                    id: self.id.clone(),
                    identity_ref: self.identity.clone(),
                    binding_generation: 0,
                    folder_id: None,
                    query: String::new(),
                    selected_ids: Vec::new(),
                    model_selection: None,
                    composer_draft: String::new(),
                },
                history: Vec::new(),
                usage: DocumentUsage::from_observations(UsageOrigin::Fresh, BTreeMap::new()),
                operations: BTreeMap::new(),
            },
            Err(e) => return Err(e),
        };
        record.view.binding_generation = record
            .view
            .binding_generation
            .checked_add(1)
            .ok_or_else(|| invalid("Library generation exhausted"))?;
        self.save(&record)?;
        Ok(record.view)
    }
    pub(crate) fn inspect_current(&self) -> Result<View, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        match self.require(&self.id) {
            Ok(record) => Ok(record.view),
            Err(StoreError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(View {
                id: String::new(),
                identity_ref: self.identity.clone(),
                binding_generation: 0,
                folder_id: None,
                query: String::new(),
                selected_ids: Vec::new(),
                model_selection: None,
                composer_draft: String::new(),
            }),
            Err(e) => Err(e),
        }
    }
    pub(crate) fn view(&self, id: &str) -> Result<View, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        Ok(self.require(id)?.view)
    }
    pub(crate) fn bind(
        &self,
        id: &str,
        generation: u64,
        folder: Option<String>,
        query: String,
        selected: Vec<String>,
        runtime: &crate::identities::IdentityRuntime,
    ) -> Result<View, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        if self.active.lock().expect("library turn").is_some() {
            return Err(invalid("Library request is active"));
        }
        let mut record = self.require(id)?;
        if record.view.binding_generation != generation || runtime.fingerprint != self.identity {
            return Err(invalid("Stale library binding"));
        }
        validate_folder(runtime, folder.as_deref())?;
        for document in &selected {
            if !crate::store::valid_id(document) {
                return Err(invalid("Document is not in this library"));
            }
            runtime
                .store
                .read_meta(document)
                .map_err(|_| invalid("Document is not in this library"))?;
        }
        let mut selected = selected;
        selected.sort();
        selected.dedup();
        record.view.binding_generation = record
            .view
            .binding_generation
            .checked_add(1)
            .ok_or_else(|| invalid("Library generation exhausted"))?;
        record.view.folder_id = folder;
        record.view.query = query;
        record.view.selected_ids = selected;
        self.save(&record)?;
        Ok(record.view)
    }
    pub(crate) fn preferences(
        &self,
        id: &str,
        model: Option<crate::model_selection::ModelChoice>,
        draft: Option<String>,
    ) -> Result<View, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        let mut record = self.require(id)?;
        if let Some(model) = model {
            if model
                .route
                .as_deref()
                .is_some_and(|v| v.trim().is_empty() || v.contains(['\n', '\0']))
                || model
                    .thinking
                    .as_deref()
                    .is_some_and(|v| v.trim().is_empty() || v.contains(['\n', '\0']))
            {
                return Err(invalid("Invalid model selection"));
            }
            record.view.model_selection = Some(model);
        }
        if let Some(draft) = draft {
            record.view.composer_draft = draft;
        }
        self.save(&record)?;
        Ok(record.view)
    }
    /// REQ-PAP-356 / DET-PAP-349 (issue #1462): the checks `clear` applies,
    /// without mutation, so a route can refuse before taking provider leases.
    pub(crate) fn admit_clear(&self, id: &str, generation: u64) -> Result<(), StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        self.check_clear(id, generation).map(|_| ())
    }
    fn check_clear(&self, id: &str, generation: u64) -> Result<Record, StoreError> {
        let record = self.require(id)?;
        if self.active.lock().expect("library turn").is_some() {
            return Err(invalid("Library request is active"));
        }
        if record.view.binding_generation != generation {
            return Err(invalid("Stale library binding"));
        }
        Ok(record)
    }
    /// REQ-PAP-356 / DET-PAP-349 (issue #1462): start the Library chat over.
    /// Transcript, usage and the operation journal go; the model choice and
    /// the typed draft stay; the generation advances so nothing captured for
    /// the deleted chat can act on the new one.
    pub(crate) fn clear(&self, id: &str, generation: u64) -> Result<View, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        let mut record = self.check_clear(id, generation)?;
        record.history.clear();
        record.usage = DocumentUsage::from_observations(UsageOrigin::Fresh, BTreeMap::new());
        record.operations.clear();
        record.view.binding_generation = record
            .view
            .binding_generation
            .checked_add(1)
            .ok_or_else(|| invalid("Library generation exhausted"))?;
        self.save(&record)?;
        match crate::library_fs::remove_dir_all(self.root.join("prepared")) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(record.view)
    }
    pub(crate) fn admit_sources(&self, id: &str) -> Result<(), StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        self.require(id)?;
        crate::identities::atomic_write_owner_only(
            &self
                .root
                .join("source-contexts")
                .join(id)
                .join("owner.json"),
            &serde_json::to_vec(
                &json!({"kind":"libraryWorkspace","id":id,"identity_ref":self.identity}),
            )
            .unwrap(),
        )?;
        Ok(())
    }
    pub(crate) fn navigation_decision(
        &self,
        id: &str,
        request: &str,
        generation: u64,
        allowed: bool,
        reason: String,
    ) -> Result<(), StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        let record = self.require(id)?;
        if record.view.binding_generation != generation
            || *self.active.lock().expect("library turn") != Some(generation)
        {
            return Err(invalid("Stale navigation decision"));
        }
        let mut requests = self.navigation.lock().expect("library navigation");
        if !requests.get(request).is_some_and(|(g, _)| *g == generation) {
            return Err(invalid("Unknown navigation request"));
        }
        let (_, sender) = requests.remove(request).unwrap();
        sender
            .send((allowed, reason))
            .map_err(|_| invalid("Navigation request has ended"))
    }
    fn update_conversation<T>(
        &self,
        id: &str,
        update: impl FnOnce(&mut Record) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        let mut record = self.require(id)?;
        let result = update(&mut record)?;
        self.save(&record)?;
        Ok(result)
    }
}
pub(crate) fn validate_folder(
    runtime: &crate::identities::IdentityRuntime,
    folder: Option<&str>,
) -> Result<(), StoreError> {
    if let Some(id) = folder {
        if !runtime
            .folders
            .folders()
            .map_err(|e| invalid(e.to_string()))?
            .iter()
            .any(|f| f.id == id)
        {
            return Err(invalid("Destination folder is missing"));
        }
    }
    Ok(())
}
fn within(
    runtime: &crate::identities::IdentityRuntime,
    scope: Option<&str>,
    document: &str,
) -> Result<bool, StoreError> {
    let Some(scope) = scope else { return Ok(true) };
    let folders = runtime
        .folders
        .folders()
        .map_err(|e| invalid(e.to_string()))?;
    let mut folder = runtime
        .folders
        .folder_for(document)
        .map_err(|e| invalid(e.to_string()))?;
    while let Some(id) = folder {
        if id == scope {
            return Ok(true);
        }
        folder = folders
            .iter()
            .find(|f| f.id == id)
            .and_then(|f| f.parent_id.clone());
    }
    Ok(false)
}
impl ConversationPersistence for LibraryConversationStore {
    fn read_chat(&self, id: &str) -> Result<Vec<ChatTurn>, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        Ok(self.require(id)?.history)
    }
    fn append_chat(&self, id: &str, turns: &[ChatTurn]) -> Result<(), StoreError> {
        self.update_conversation(id, |r| {
            r.history.extend_from_slice(turns);
            Ok(())
        })
    }
    fn append_chat_replacing(
        &self,
        id: &str,
        replaces: &str,
        turns: &[ChatTurn],
    ) -> Result<bool, StoreError> {
        self.update_conversation(id, |r| {
            let dropped =
                crate::authoring::persistence::drop_failed_attempt(&mut r.history, replaces);
            r.history.extend_from_slice(turns);
            Ok(dropped)
        })
    }
    fn read_usage(&self, id: &str) -> Result<DocumentUsage, StoreError> {
        let _lock = self.lock.lock().expect("library conversation");
        Ok(self.require(id)?.usage)
    }
    fn account_calls(
        &self,
        id: &str,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError> {
        self.update_conversation(id, |r| {
            r.usage.observe_calls(calls, provider, model)?;
            Ok(r.usage.clone())
        })
    }
}
