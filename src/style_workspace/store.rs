//! Canonical workspace persistence and immutable catalogue publication.
use crate::library_fs::{self as fs, OpenOptions};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::designs::DesignCatalog;

#[path = "admission.rs"]
mod admission;
#[path = "content_session.rs"]
mod content_session;
#[path = "conversation.rs"]
mod conversation;
#[path = "draft.rs"]
mod draft;
#[path = "previews.rs"]
mod previews;
#[path = "publication.rs"]
mod publication;
use super::model::{ComposerDrafts, Envelope, ModelSelection, DEFAULT_SAMPLE_HTML, SCHEMA_VERSION};

pub(crate) struct ContentPreferenceChanges {
    model: Option<ModelSelection>,
    comments: Option<bool>,
    picker_visibility: Option<(String, bool)>,
    default_style_id: Option<String>,
}

impl ContentPreferenceChanges {
    pub(crate) fn new(
        model: Option<ModelSelection>,
        comments: Option<bool>,
        picker_visibility: Option<(String, bool)>,
        default_style_id: Option<String>,
    ) -> Self {
        Self {
            model,
            comments,
            picker_visibility,
            default_style_id,
        }
    }
}

pub use previews::{Destination, PreviewOrigin, RegisterPreview, SelectPreview};
pub use publication::{
    shipped_default_style_view, IdentityDefaultStyleOption, IdentityDefaultStyleView,
};
pub(super) fn validate_content_source(
    source: &super::StyleSource,
) -> Result<(), StyleWorkspaceError> {
    super::validation::validate_source(source)
}
pub(super) fn validate_content_sample(html: &str) -> Result<(), StyleWorkspaceError> {
    super::validation::validate_html(html)
}
#[derive(Debug)]
pub enum StyleWorkspaceError {
    InvalidInput(String),
    NotFound,
    Busy,
    ReadOnly,
    LimitExceeded,
    Stopped,
    DependencyConflict(String),
    OutOfScope(String),
    StaleRevision,
    IdempotencyConflict,
    Io(io::Error),
    Corrupt(String),
}

impl std::fmt::Display for StyleWorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(message) => write!(f, "{message}"),
            Self::Busy => write!(f, "stop the running request before saving or discarding"),
            Self::LimitExceeded => write!(f, "style operation exceeds the result limit"),
            Self::ReadOnly => write!(f, "this context is read-only"),
            Self::Stopped => write!(f, "the style turn is no longer active"),
            Self::DependencyConflict(message) => write!(f, "{message}"),
            Self::NotFound => write!(f, "workspace not found"),
            Self::OutOfScope(message) => write!(f, "{message}"),
            Self::StaleRevision => write!(f, "the workspace changed since it was last read"),
            Self::IdempotencyConflict => {
                write!(f, "the same request id was reused with different input")
            }
            Self::Io(error) => write!(f, "workspace storage failed: {error}"),
            Self::Corrupt(message) => write!(f, "workspace data is invalid: {message}"),
        }
    }
}

impl std::error::Error for StyleWorkspaceError {}

impl From<io::Error> for StyleWorkspaceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl StyleWorkspaceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "INVALID_INPUT",
            Self::NotFound => "NOT_FOUND",
            Self::Busy => "BUSY",
            Self::ReadOnly => "READ_ONLY",
            Self::LimitExceeded => "LIMIT_EXCEEDED",
            Self::Stopped => "STOPPED",
            Self::DependencyConflict(_) => "DEPENDENCY_CONFLICT",
            Self::OutOfScope(_) => "OUT_OF_SCOPE",
            Self::StaleRevision => "STALE_REVISION",
            Self::IdempotencyConflict => "IDEMPOTENCY_CONFLICT",
            Self::Io(_) => "IO_FAILURE",
            Self::Corrupt(_) => "IO_FAILURE",
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self, Self::Io(_))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StyleRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<super::source::StyleSource>,
    id: String,
    catalogue_key: String,
    label: String,
    description: String,
    ownership: String,
    base_version: Option<u32>,
    revision: u64,
    dirty: bool,
    item_count: u32,
    source_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceState {
    id: String,
    revision: u64,
    catalogue_revision: u64,
    model_selection: ModelSelection,
    comments_enabled: bool,
    #[serde(default)]
    picker_excluded_catalogue_keys: BTreeSet<String>,
    #[serde(default)]
    default_style_id: Option<String>,
    active_turn_id: Option<String>,
    composer_drafts: ComposerDrafts,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    schema_version: u32,
    sequence: u64,
    prior_sequence: Option<u64>,
    workspace: WorkspaceState,
    #[serde(default)]
    json_results: BTreeMap<String, StoredJson>,
    #[serde(default)]
    confirmations: BTreeMap<String, ConfirmationRecord>,
    save_intent: Option<publication::SaveIntent>,
    conversation: Option<conversation::ConversationRecord>,
    draft: Option<draft::WorkspaceDraft>,
    checksum: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredJson {
    payload_hash: String,
    envelope: Envelope<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfirmationRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<u64>,
    id: String,
    action: String,
}

pub struct StyleWorkspaceStore {
    root: PathBuf,
    lock: Mutex<()>,
    live_turns: Mutex<HashSet<(String, String)>>,
    previews: Mutex<previews::Registry>,
    catalogue_snapshot: Mutex<Option<publication::CatalogueSnapshot>>,
    #[cfg(test)]
    publication_fault: std::sync::atomic::AtomicU8,
}

impl StyleWorkspaceStore {
    pub fn new(profile_dir: &Path) -> Result<Self, StyleWorkspaceError> {
        let root = profile_dir.join("style-workspaces");
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            lock: Mutex::new(()),
            live_turns: Mutex::new(HashSet::new()),
            previews: Mutex::new(previews::Registry::default()),
            catalogue_snapshot: Mutex::new(None),
            #[cfg(test)]
            publication_fault: std::sync::atomic::AtomicU8::new(0),
        })
    }

    /// Validate canonical content before admitting identity-local conversation sources.
    pub(crate) fn admit_sources(&self, id: &str) -> Result<(), StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace source admission");
        self.require(id)?;
        let dir = self.root.join("source-contexts").join(id);
        fs::create_dir_all(&dir)?;
        let owner =
            serde_json::to_vec(&serde_json::json!({"kind":"styleWorkspace","id":id})).unwrap();
        let path = dir.join("owner.json");
        if !path.exists() {
            write_atomic(&dir.join("owner.tmp"), &path, &owner)?;
        }
        Ok(())
    }

    pub fn issue_confirmation(
        &self,
        workspace_id: &str,
        request_id: String,
        expected_revision: u64,
        action: String,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("style workspace lock");
        let payload_hash = hash_json(&serde_json::json!({
            "expectedWorkspaceRevision": expected_revision,
            "action": action,
        }));
        let mut snapshot = self.require(workspace_id)?;
        if let Some(prior) = json_replay(&snapshot, &request_id, &payload_hash)? {
            return Ok(prior);
        }
        if snapshot.workspace.revision != expected_revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        if action != "discard" {
            let style_id = action.strip_prefix("deleteStyle:").ok_or_else(|| {
                StyleWorkspaceError::InvalidInput("unknown confirmation action".into())
            })?;
            if !publication::safe_id(style_id)
                || !snapshot
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.content.styles.contains_key(style_id))
            {
                return Err(StyleWorkspaceError::InvalidInput(
                    "style deletion confirmation requires an existing style".into(),
                ));
            }
        }
        let id = new_id()?;
        let confirmed_action = action.clone();
        snapshot.confirmations.insert(
            id.clone(),
            ConfirmationRecord {
                revision: Some(expected_revision),
                id: id.clone(),
                action,
            },
        );
        let envelope = Envelope::ok(
            Some(request_id.clone()),
            snapshot.workspace.revision,
            serde_json::json!({ "confirmationId": id, "action": confirmed_action }),
        );
        json_store(&mut snapshot, request_id, payload_hash, envelope.clone());
        self.commit(snapshot)?;
        Ok(envelope)
    }

    #[cfg(test)]
    fn create_empty(&self) -> Result<Snapshot, StyleWorkspaceError> {
        self.create_empty_with_default(None)
    }

    pub(super) fn create_empty_with_default(
        &self,
        default_choice: Option<&crate::model_selection::ModelChoice>,
    ) -> Result<Snapshot, StyleWorkspaceError> {
        let model_selection = default_choice
            .map(ModelSelection::from_choice)
            .unwrap_or_else(|| ModelSelection {
                model_id: String::new(),
                thinking: None,
                route_mode: None,
                thinking_effort: None,
            });
        Ok(Snapshot {
            schema_version: SCHEMA_VERSION,
            sequence: 0,
            prior_sequence: None,
            workspace: WorkspaceState {
                id: new_id()?,
                revision: 0,
                catalogue_revision: self.catalogue_revision()?,
                model_selection,
                comments_enabled: false,
                picker_excluded_catalogue_keys: BTreeSet::new(),
                default_style_id: None,
                active_turn_id: None,
                composer_drafts: ComposerDrafts::default(),
            },
            json_results: BTreeMap::new(),
            confirmations: BTreeMap::new(),
            save_intent: None,
            conversation: None,
            draft: None,
            checksum: String::new(),
        })
    }
    fn require(&self, workspace_id: &str) -> Result<Snapshot, StyleWorkspaceError> {
        let snapshot = self.load_active()?.ok_or(StyleWorkspaceError::NotFound)?;
        if snapshot.workspace.id != workspace_id {
            return Err(StyleWorkspaceError::NotFound);
        }
        Ok(snapshot)
    }

    fn load_active(&self) -> Result<Option<Snapshot>, StyleWorkspaceError> {
        self.load_active_raw()?
            .map(|snapshot| self.reconcile_publication(snapshot))
            .transpose()
    }

    fn load_active_raw(&self) -> Result<Option<Snapshot>, StyleWorkspaceError> {
        let active = self.root.join("ACTIVE");
        if !active.exists() {
            return Ok(None);
        }
        let workspace_id = fs::read_to_string(&active)?.trim().to_string();
        if workspace_id.is_empty() {
            return Err(StyleWorkspaceError::Corrupt(
                "ACTIVE pointer is empty".into(),
            ));
        }
        let current = self.root.join(&workspace_id).join("CURRENT");
        if !current.exists() {
            return Err(StyleWorkspaceError::Corrupt(
                "CURRENT pointer is missing".into(),
            ));
        }
        let pointer: CurrentPointer = serde_json::from_str(&fs::read_to_string(&current)?)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
        let path = self
            .root
            .join(&workspace_id)
            .join("revisions")
            .join(format!("{}.json", pointer.sequence));
        let raw = fs::read_to_string(&path)?;
        let compact = compact_snapshot(&raw);
        let snapshot: Snapshot = serde_json::from_str(&raw)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
        if snapshot.checksum != pointer.checksum
            || !compact
                .rsplit_once(",\"checksum\":")
                .is_some_and(|(body, _)| {
                    hash_bytes(format!("{body},\"checksum\":\"\"}}").as_bytes())
                        == snapshot.checksum
                })
        {
            return Err(StyleWorkspaceError::Corrupt(
                "workspace checksum mismatch".into(),
            ));
        }
        if snapshot.schema_version != SCHEMA_VERSION
            || snapshot.workspace.id != workspace_id
            || snapshot.sequence != pointer.sequence
            || snapshot.draft.is_none()
        {
            return Err(StyleWorkspaceError::Corrupt(
                "unsupported or invalid canonical workspace".into(),
            ));
        }
        // REQ-PAP-427 / DET-PAP-433 (issues #1787, #1866): revisions are
        // immutable and checksummed, so a positional model id is translated on
        // read; the next commit stores the reference.
        let mut snapshot = snapshot;
        if let Some(reference) =
            crate::model_selection::migrate::translate(&snapshot.workspace.model_selection.model_id)
        {
            snapshot.workspace.model_selection.model_id = reference;
        }
        Ok(Some(snapshot))
    }

    fn commit(&self, mut snapshot: Snapshot) -> Result<(), StyleWorkspaceError> {
        snapshot.sequence += 1;
        if snapshot.sequence > 1 {
            snapshot.prior_sequence = Some(snapshot.sequence - 1);
        }
        snapshot.checksum = checksum_of(&snapshot);
        self.write_revision(&snapshot)
    }

    fn write_revision(&self, snapshot: &Snapshot) -> Result<(), StyleWorkspaceError> {
        let dir = self.root.join(&snapshot.workspace.id);
        let revisions = dir.join("revisions");
        fs::create_dir_all(&revisions)?;
        let final_path = revisions.join(format!("{}.json", snapshot.sequence));
        let temp_path = revisions.join(format!("{}.json.tmp", snapshot.sequence));
        let encoded = serde_json::to_vec_pretty(snapshot)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
        write_atomic(&temp_path, &final_path, &encoded)?;
        sync_dir(&revisions)?;
        let pointer = CurrentPointer {
            sequence: snapshot.sequence,
            checksum: snapshot.checksum.clone(),
        };
        let pointer_bytes = serde_json::to_vec(&pointer)
            .map_err(|error| StyleWorkspaceError::Corrupt(error.to_string()))?;
        let current_tmp = dir.join("CURRENT.tmp");
        let current = dir.join("CURRENT");
        write_atomic(&current_tmp, &current, &pointer_bytes)?;
        sync_dir(&dir)?;
        write_atomic(
            &self.root.join("ACTIVE.tmp"),
            &self.root.join("ACTIVE"),
            snapshot.workspace.id.as_bytes(),
        )?;
        sync_dir(&self.root)?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct CurrentPointer {
    sequence: u64,
    checksum: String,
}

// Validate the original JSON bytes before decoding a reduced persistence shape.
fn compact_snapshot(raw: &str) -> String {
    let mut result = String::with_capacity(raw.len());
    let mut quoted = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if quoted {
            result.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
            result.push(ch);
        } else if !ch.is_ascii_whitespace() {
            result.push(ch);
        }
    }
    result
}
fn json_replay(
    snapshot: &Snapshot,
    request_id: &str,
    payload_hash: &str,
) -> Result<Option<Envelope<serde_json::Value>>, StyleWorkspaceError> {
    if let Some(prior) = snapshot.json_results.get(request_id) {
        if prior.payload_hash == payload_hash {
            return Ok(Some(prior.envelope.clone()));
        }
        return Err(StyleWorkspaceError::IdempotencyConflict);
    }
    Ok(None)
}

fn json_store(
    snapshot: &mut Snapshot,
    request_id: String,
    payload_hash: String,
    envelope: Envelope<serde_json::Value>,
) {
    snapshot.json_results.insert(
        request_id,
        StoredJson {
            payload_hash,
            envelope,
        },
    );
}

fn checksum_of(snapshot: &Snapshot) -> String {
    let mut clone = snapshot.clone();
    clone.checksum.clear();
    hash_json(&clone)
}

fn hash_json<T: Serialize>(value: &T) -> String {
    let encoded = serde_json::to_vec(value).unwrap_or_default();
    hash_bytes(&encoded)
}

fn hash_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn new_id() -> Result<String, StyleWorkspaceError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| StyleWorkspaceError::Io(io::Error::other(error.to_string())))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn write_atomic(temp: &Path, dest: &Path, bytes: &[u8]) -> Result<(), StyleWorkspaceError> {
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temp, dest)?;
    Ok(())
}

fn sync_dir(path: &Path) -> Result<(), StyleWorkspaceError> {
    crate::library_fs::sync_path(path)?;
    Ok(())
}

fn validate_comment_drafts(
    comments: &Option<Vec<serde_json::Value>>,
) -> Result<(), StyleWorkspaceError> {
    if let Some(drafts) = comments {
        let mut keys = HashSet::new();
        if drafts.len() > 100 {
            return Err(StyleWorkspaceError::LimitExceeded);
        }
        for draft in drafts {
            let valid = draft.as_object().is_some_and(|o| o.len() == 3)
                && draft["key"].as_str().is_some_and(|key| {
                    !key.is_empty() && key.len() <= 256 && keys.insert(key.to_string())
                })
                && draft["text"]
                    .as_str()
                    .is_some_and(|text| text.encode_utf16().count() <= 16384)
                && draft["originContext"]
                    .as_object()
                    .is_some_and(|o| o.len() == 2)
                && draft["originContext"]["kind"] == "style"
                && draft["originContext"]["styleId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty() && id.len() <= 128);
            if !valid {
                return Err(StyleWorkspaceError::InvalidInput(
                    "invalid style comment draft".into(),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod canonical_persistence_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ut_pap_592_canonical_checksum_and_unsupported_snapshot_refusal() {
        // CONFORMANCE: REQ-PAP-332 / UT-PAP-592
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: decoding away obsolete fields bypasses checksum validation,
        // or opening unsupported data seeds replacements and overwrites the pointer.
        let tmp = tempfile::tempdir().unwrap();
        let store = StyleWorkspaceStore::new(tmp.path()).unwrap();
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let view = store
            .open_content(&catalogue, "open".into())
            .unwrap()
            .data
            .unwrap();
        let w = view["id"].as_str().unwrap();
        let snapshot = store.require(w).unwrap();
        let path = store
            .root
            .join(w)
            .join("revisions")
            .join(format!("{}.json", snapshot.sequence));
        let original = fs::read(&path).unwrap();
        let pointer = fs::read(store.root.join(w).join("CURRENT")).unwrap();
        let reopened = StyleWorkspaceStore::new(tmp.path()).unwrap();
        assert_eq!(reopened.content_view(w).unwrap(), view);
        let mut tampered = String::from_utf8(original.clone()).unwrap();
        tampered = tampered.replace("\"commentsEnabled\": false", "\"commentsEnabled\": true");
        fs::write(&path, tampered).unwrap();
        assert!(matches!(
            reopened.content_view(w),
            Err(StyleWorkspaceError::Corrupt(_))
        ));
        assert_eq!(
            fs::read(store.root.join(w).join("CURRENT")).unwrap(),
            pointer
        );
        fs::write(&path, &original).unwrap();
        let mut unsupported = snapshot.clone();
        unsupported.draft = None;
        store.commit(unsupported).unwrap();
        let pointer = fs::read(store.root.join(w).join("CURRENT")).unwrap();
        assert!(matches!(
            reopened.open_content(&catalogue, "unsupported".into()),
            Err(StyleWorkspaceError::Corrupt(_))
        ));
        assert_eq!(
            fs::read(store.root.join(w).join("CURRENT")).unwrap(),
            pointer
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
    #[test]
    fn ut_pap_581_only_canonical_store_modules_are_executable() {
        // CONFORMANCE: REQ-PAP-321 / UT-PAP-581
        // CONFORMANCE: REQ-PAP-323 / UT-PAP-583
        // COUNTEREXAMPLE: a retired module or exported tool remains executable despite absent HTTP routes.
        // DD-094 / UT-PAP-162: repository assets resolve from the checkout in
        // which Cargo runs this test, never from the checkout that compiled it.
        let root = Path::new(".");
        for name in [
            "execution",
            "tools",
            "history",
            "mutations",
            "creation",
            "navigation",
            "inspection",
            "samples",
            "review_jobs",
            "review",
            "renderer",
            "geometry",
            "patch",
        ] {
            assert!(
                !root
                    .join("src/style_workspace")
                    .join(format!("{name}.rs"))
                    .exists(),
                "retired module {name}"
            );
        }
        let exports = fs::read_to_string(root.join("src/style_workspace/mod.rs")).unwrap();
        for symbol in [
            "style_editor_tools",
            "dispatch_style_tool",
            "ResetStyleChanges",
            "ReverseStyleEdit",
            "ValidateStyle",
            "WorkspaceView",
        ] {
            assert!(!exports.contains(symbol), "retired export {symbol}");
        }
        let snapshot = StyleWorkspaceStore::new(tempfile::tempdir().unwrap().path())
            .unwrap()
            .create_empty()
            .unwrap();
        let encoded = serde_json::to_value(snapshot).unwrap();
        for field in [
            "operations",
            "events",
            "turns",
            "reviewJobs",
            "requestResults",
        ] {
            assert!(encoded.get(field).is_none(), "retired state {field}");
        }
        for field in [
            "parkingIds",
            "workingIds",
            "styles",
            "sampleBindings",
            "viewsByStyleId",
        ] {
            assert!(
                encoded["workspace"].get(field).is_none(),
                "retired workspace state {field}"
            );
        }
        assert_eq!(
            encoded["workspace"]["composerDrafts"],
            json!({"revision":0,"ordinary":"","comments":[]})
        );
    }
}
