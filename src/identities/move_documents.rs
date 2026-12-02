//! Moving library folders and documents to another identity by signed
//! hand-over (REQ-PAP-392 / SYS-PAP-226 / DET-PAP-392, issue #1488).
//!
//! A moved document keeps its id, so it may live in exactly one identity's
//! library at any moment (DD-191). Each document is staged in the target,
//! then the source package is retired to the source's history, then the staged
//! package is promoted. A journal in the target, written before anything moves
//! and holding every signed statement, lets a retry or a restart finish an
//! interrupted move without signing again.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use serde::{Deserialize, Serialize};

use crate::handover::{HandoverStatement, LastPublication};
use crate::library_folders::{FolderError, MAX_FOLDER_DEPTH};
use crate::library_fs as fs;
use crate::store::{DocumentMeta, DocumentStore, StoreError};

use super::{
    build_runtime,
    copy::promote_package,
    lifecycle::{atomic_write_owner_only, profile_dir, validate_fingerprint},
    IdentitiesError, IdentityRegistry, IdentityRuntime, ProfileState, ProfileView, Transport,
};

const JOURNAL_VERSION: u8 = 1;
const MOVE_JOURNAL: &str = "move-journal.json";
const MOVE_STAGING: &str = ".move-staging";
/// The source keeps what it does not carry here, beside its document store.
pub const HANDED_OVER: &str = "handed-over";
/// Package files that travel with a moved document; everything else stays.
const CARRIED: [&str; 5] = [
    "document.html",
    "chat.json",
    "history.json",
    "usage.json",
    "received.html",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoveSubjectKind {
    Folder,
    Document,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveSubject {
    pub kind: MoveSubjectKind,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveRequest {
    pub subject: MoveSubject,
    #[serde(default)]
    pub destination_parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MoveRefusal {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct NotCarried {
    /// Documents with chat sources or managed copies of files.
    pub sources: usize,
    /// Documents with access to files or folders on this computer.
    pub file_access: usize,
    /// Documents with permission to send files to a model.
    pub upload_consents: usize,
    /// Documents with a kept-up-to-date exported copy.
    pub exports: usize,
}

#[derive(Debug, Serialize)]
pub struct MovePreview {
    pub identity: ProfileView,
    pub folders: usize,
    pub documents: usize,
    pub published: usize,
    pub shared: usize,
    pub received: usize,
    /// Paths, below the destination, of moved folders that merge.
    pub merges: Vec<String>,
    /// Folder levels the subject occupies: 0 for a document, 1 plus the
    /// levels below it for a folder (the picker greys out too-deep places).
    pub levels: usize,
    pub not_carried: NotCarried,
    pub refusals: Vec<MoveRefusal>,
}

/// One folder of the target identity, for the move Dialog's Folder Picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DestinationFolder {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
    /// The folder holds a document or a subfolder (its mark is filled).
    pub populated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MoveDisposition {
    Moved,
    Existing,
}

/// Issue #1562 / REQ-PAP-392: how far a running move is, for the dialog's
/// progress indicator. Counts documents, the unit the person recognises.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MoveProgress {
    pub done: usize,
    pub total: usize,
}

/// Forgets a move's progress however the move ends.
struct ProgressEntry<'a> {
    registry: &'a IdentityRegistry,
    operation_id: &'a str,
}

#[cfg(test)]
thread_local! {
    /// UT-PAP-949: every progress step a move published on this thread.
    pub(super) static PROGRESS_STEPS: std::cell::RefCell<Vec<(usize, usize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl ProgressEntry<'_> {
    fn set(&self, done: usize, total: usize) {
        #[cfg(test)]
        PROGRESS_STEPS.with(|steps| steps.borrow_mut().push((done, total)));
        self.registry
            .move_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.operation_id.to_string(), MoveProgress { done, total });
    }
}

impl Drop for ProgressEntry<'_> {
    fn drop(&mut self) {
        self.registry
            .move_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(self.operation_id);
    }
}

#[derive(Debug, Serialize)]
pub struct MoveResult {
    pub disposition: MoveDisposition,
    pub identity: ProfileView,
    /// The destination folder of a folder subject.
    pub folder_id: Option<String>,
    pub documents: Vec<String>,
}

#[derive(Debug)]
pub enum MoveError {
    Identity(IdentitiesError),
    Store(StoreError),
    Folder(FolderError),
    Refused(Vec<MoveRefusal>),
}

impl std::fmt::Display for MoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Identity(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
            Self::Folder(error) => error.fmt(f),
            Self::Refused(refusals) => {
                let reasons: Vec<&str> = refusals.iter().map(|r| r.reason).collect();
                write!(f, "the move was refused: {}", reasons.join(", "))
            }
        }
    }
}

impl std::error::Error for MoveError {}

impl From<IdentitiesError> for MoveError {
    fn from(error: IdentitiesError) -> Self {
        Self::Identity(error)
    }
}
impl From<StoreError> for MoveError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
impl From<FolderError> for MoveError {
    fn from(error: FolderError) -> Self {
        Self::Folder(error)
    }
}
impl From<io::Error> for MoveError {
    fn from(error: io::Error) -> Self {
        Self::Store(StoreError::Io(error))
    }
}

fn refused(reason: &'static str) -> MoveError {
    MoveError::Refused(vec![MoveRefusal {
        reason,
        document_id: None,
    }])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum MoveStatus {
    Pending,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlannedFolder {
    source_id: String,
    name: String,
    /// Index of the planned parent; `None` is the destination parent.
    parent: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PlannedDocument {
    id: String,
    /// Index of the planned folder; `None` is the destination parent.
    folder: Option<usize>,
    immutable: bool,
    statement: Option<HandoverStatement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MoveRecord {
    operation_id: String,
    source_identity: String,
    target_identity: String,
    subject: MoveSubject,
    destination_parent: Option<String>,
    folders: Vec<PlannedFolder>,
    documents: Vec<PlannedDocument>,
    status: MoveStatus,
    /// Destination folder ids, filled in as the folders are found or made.
    #[serde(default)]
    destination_folders: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct MoveJournal {
    version: u8,
    records: Vec<MoveRecord>,
}

fn journal_path(profile: &Path) -> PathBuf {
    profile.join(MOVE_JOURNAL)
}

fn read_journal(profile: &Path) -> Result<MoveJournal, MoveError> {
    let bytes = match fs::read(journal_path(profile)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(MoveJournal {
                version: JOURNAL_VERSION,
                records: Vec::new(),
            })
        }
        Err(error) => return Err(error.into()),
    };
    let journal: MoveJournal = serde_json::from_slice(&bytes).map_err(|error| {
        IdentitiesError::Corrupt(format!("cannot read the move journal: {error}"))
    })?;
    if journal.version != JOURNAL_VERSION {
        return Err(IdentitiesError::Corrupt(format!(
            "unsupported move journal version {}",
            journal.version
        ))
        .into());
    }
    Ok(journal)
}

fn write_journal(profile: &Path, journal: &MoveJournal) -> Result<(), MoveError> {
    let bytes = serde_json::to_vec_pretty(journal).map_err(|error| {
        IdentitiesError::Corrupt(format!("cannot encode the move journal: {error}"))
    })?;
    atomic_write_owner_only(&journal_path(profile), &bytes)?;
    Ok(())
}

fn valid_operation_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

// Test-only fault injection after a named step of one document's move.
#[cfg(test)]
thread_local! {
    pub(super) static MOVE_FAULT: std::cell::RefCell<Option<&'static str>> =
        const { std::cell::RefCell::new(None) };
}

fn fault(step: &'static str) -> Result<(), MoveError> {
    #[cfg(test)]
    {
        let hit = MOVE_FAULT.with(|fault| *fault.borrow() == Some(step));
        if hit {
            MOVE_FAULT.with(|fault| *fault.borrow_mut() = None);
            return Err(io::Error::other(format!("injected fault after {step}")).into());
        }
    }
    let _ = step;
    Ok(())
}

/// What the plan needs from the source, gathered once.
struct Plan {
    levels: usize,
    folders: Vec<PlannedFolder>,
    documents: Vec<(DocumentMeta, Option<usize>)>,
    refusals: Vec<MoveRefusal>,
    merges: Vec<String>,
}

impl IdentityRegistry {
    /// The document services of one established profile, without selecting it.
    pub(super) async fn document_services_for(
        &self,
        fingerprint: &str,
    ) -> Result<Arc<IdentityRuntime>, IdentitiesError> {
        let current = self.current();
        if current.fingerprint == fingerprint {
            return Ok(current);
        }
        let mut runtimes = self.document_runtimes.lock().await;
        if let Some(runtime) = runtimes.get(fingerprint) {
            return Ok(runtime.clone());
        }
        let runtime = build_runtime(
            &profile_dir(&self.data_dir, fingerprint),
            self.derived_dir(fingerprint).as_deref(),
            fingerprint,
            Transport::Disabled,
            None,
            None,
            false,
            None,
        )
        .await?;
        runtimes.insert(fingerprint.to_string(), runtime.clone());
        Ok(runtime)
    }

    fn target_view(&self, target: &str) -> Result<ProfileView, MoveError> {
        let view = self
            .list()
            .into_iter()
            .find(|profile| profile.fingerprint == target)
            .ok_or_else(|| refused("unknown_target"))?;
        if view.active {
            return Err(refused("active_target"));
        }
        if view.state != ProfileState::Established {
            return Err(refused("target_not_established"));
        }
        Ok(view)
    }

    fn plan(
        source: &IdentityRuntime,
        target: &IdentityRuntime,
        request: &MoveRequest,
    ) -> Result<Plan, MoveError> {
        let mut refusals = Vec::new();
        let mut folders = Vec::new();
        let mut documents = Vec::new();
        let mut merges = Vec::new();
        let mut levels = 0;
        if let Some(parent) = request.destination_parent.as_deref() {
            if target.folders.folder(parent)?.is_none() {
                return Err(refused("destination_not_found"));
            }
        }
        let destination_depth = target
            .folders
            .depth(request.destination_parent.as_deref())?;
        match request.subject.kind {
            MoveSubjectKind::Folder => {
                let Some(root) = source.folders.folder(&request.subject.id)? else {
                    return Err(refused("subject_not_found"));
                };
                levels = 1 + source.folders.height(&root.id)?;
                if destination_depth + levels > MAX_FOLDER_DEPTH {
                    refusals.push(MoveRefusal {
                        reason: "too_deep",
                        document_id: None,
                    });
                }
                // Breadth first: every parent is planned before its children.
                folders.push(PlannedFolder {
                    source_id: root.id.clone(),
                    name: root.name.clone(),
                    parent: None,
                });
                let mut cursor = 0;
                while cursor < folders.len() {
                    for child in source.folders.children(Some(&folders[cursor].source_id))? {
                        folders.push(PlannedFolder {
                            source_id: child.id,
                            name: child.name,
                            parent: Some(cursor),
                        });
                    }
                    cursor += 1;
                }
                // Which moved folders meet a same-name folder in the target.
                let mut mapped: Vec<Option<String>> = Vec::with_capacity(folders.len());
                for folder in &folders {
                    let parent = match folder.parent {
                        None => Some(request.destination_parent.clone()),
                        Some(index) => mapped[index].clone().map(Some),
                    };
                    let existing = match parent {
                        Some(parent) => target
                            .folders
                            .child_named(parent.as_deref(), &folder.name)?,
                        None => None,
                    };
                    if existing.is_some() {
                        merges.push(planned_path(&folders, folder));
                    }
                    mapped.push(existing.map(|folder| folder.id));
                }
                for (index, folder) in folders.iter().enumerate() {
                    for id in source.folders.documents_in(&folder.source_id)? {
                        match source.store.read_meta(&id) {
                            Ok(meta) => documents.push((meta, Some(index))),
                            // A stale membership names no document; skip it.
                            Err(StoreError::NotFound) => {}
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
            }
            MoveSubjectKind::Document => match source.store.read_meta(&request.subject.id) {
                Ok(meta) => documents.push((meta, None)),
                Err(StoreError::NotFound | StoreError::InvalidId) => {
                    return Err(refused("subject_not_found"))
                }
                Err(error) => return Err(error.into()),
            },
        }
        let unsettled: BTreeSet<String> = source
            .deliveries
            .list()
            .map_err(|error| StoreError::Corrupt(error.to_string()))?
            .into_iter()
            .filter(|job| job.state.unsettled())
            .filter_map(|job| match job.payload {
                crate::deliveries::DeliveryPayload::Send { document_id, .. }
                | crate::deliveries::DeliveryPayload::ReviewShare { document_id, .. } => {
                    Some(document_id)
                }
                _ => None,
            })
            .collect();
        for (meta, _) in &documents {
            let id = Some(meta.id.clone());
            if source.turn_stops.is_live(&meta.id) {
                refusals.push(MoveRefusal {
                    reason: "document_busy",
                    document_id: id.clone(),
                });
            }
            if unsettled.contains(&meta.id) {
                refusals.push(MoveRefusal {
                    reason: "delivery_pending",
                    document_id: id.clone(),
                });
            }
            if fs::exists(target.store.package_dir(&meta.id))? {
                refusals.push(MoveRefusal {
                    reason: "conflict",
                    document_id: id,
                });
            }
        }
        Ok(Plan {
            levels,
            folders,
            documents,
            refusals,
            merges,
        })
    }

    /// REQ-PAP-392 (issue #1488): the folders of another established identity,
    /// for the move Dialog's Folder Picker. Names and nesting only.
    pub async fn move_destinations(
        &self,
        target_fingerprint: &str,
    ) -> Result<Vec<DestinationFolder>, MoveError> {
        let target_fingerprint = validate_fingerprint(target_fingerprint)?;
        self.target_view(&target_fingerprint)?;
        let target = self.document_services_for(&target_fingerprint).await?;
        let mut folders = Vec::new();
        for folder in target.folders.destination_tree()? {
            let populated = target.folders.has_children(&folder.id)?
                || !target.folders.documents_in(&folder.id)?.is_empty();
            folders.push(DestinationFolder {
                id: folder.id,
                parent_id: folder.parent_id,
                name: folder.name,
                populated,
            });
        }
        Ok(folders)
    }

    /// REQ-PAP-392: what a move would do, changing nothing.
    pub async fn preview_move(
        &self,
        target_fingerprint: &str,
        request: &MoveRequest,
    ) -> Result<MovePreview, MoveError> {
        let target_fingerprint = validate_fingerprint(target_fingerprint)?;
        let identity = self.target_view(&target_fingerprint)?;
        let _operation = self.gate.read().await;
        let source = self.current();
        let target = self.document_services_for(&target_fingerprint).await?;
        let plan = Self::plan(&source, &target, request)?;
        let mut preview = MovePreview {
            identity,
            folders: plan.folders.len(),
            documents: plan.documents.len(),
            published: 0,
            shared: 0,
            received: 0,
            merges: plan.merges,
            levels: plan.levels,
            not_carried: NotCarried::default(),
            refusals: plan.refusals,
        };
        for (meta, _) in &plan.documents {
            if meta.immutable {
                preview.received += 1;
            }
            if source
                .ledger
                .latest_for(&meta.id)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?
                .is_some()
            {
                preview.published += 1;
            }
            if !source
                .shares
                .for_document(&meta.id)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?
                .is_empty()
            {
                preview.shared += 1;
            }
            let package = source.store.package_dir(&meta.id);
            let has = |name: &str| fs::exists(package.join(name));
            if has("sources.json")? || has("managed-sources")? {
                preview.not_carried.sources += 1;
            }
            if has("source-access.json")? || has("source-symlink-consents.json")? {
                preview.not_carried.file_access += 1;
            }
            if has("model-upload-consents.json")? || has("model-upload-access.json")? {
                preview.not_carried.upload_consents += 1;
            }
            if source
                .exports
                .for_document(&meta.id)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?
                .is_some()
            {
                preview.not_carried.exports += 1;
            }
        }
        Ok(preview)
    }

    /// Issue #1562 / REQ-PAP-392: the progress of the running move with this
    /// operation id; `None` before it is admitted and after it ends.
    pub fn move_progress(&self, operation_id: &str) -> Option<MoveProgress> {
        self.move_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(operation_id)
            .copied()
    }

    /// REQ-PAP-392: move a folder subtree or one document of the active
    /// identity to another established identity, without selecting it.
    pub async fn move_to_identity(
        &self,
        target_fingerprint: &str,
        operation_id: &str,
        request: &MoveRequest,
    ) -> Result<MoveResult, MoveError> {
        let target_fingerprint = validate_fingerprint(target_fingerprint)?;
        if !valid_operation_id(operation_id) {
            return Err(IdentitiesError::Invalid(
                "move operation_id must be a lowercase UUID".into(),
            )
            .into());
        }
        let identity = self.target_view(&target_fingerprint)?;
        let progress = ProgressEntry {
            registry: self,
            operation_id,
        };
        progress.set(0, 0);
        let _operation = self.gate.read().await;
        let source = self.current();
        let target = self.document_services_for(&target_fingerprint).await?;
        let target_profile = profile_dir(&self.data_dir, &target_fingerprint);
        let source_profile = profile_dir(&self.data_dir, &source.fingerprint);

        let record = {
            let _serial = self
                .copy_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut journal = read_journal(&target_profile)?;
            match journal
                .records
                .iter()
                .find(|record| record.operation_id == operation_id)
            {
                Some(record) => {
                    if record.source_identity != source.fingerprint
                        || record.subject != request.subject
                        || record.destination_parent != request.destination_parent
                    {
                        return Err(refused("operation_reused"));
                    }
                    if record.status == MoveStatus::Complete {
                        return Ok(result(MoveDisposition::Existing, identity, record));
                    }
                    record.clone()
                }
                None => {
                    let plan = Self::plan(&source, &target, request)?;
                    if !plan.refusals.is_empty() {
                        return Err(MoveError::Refused(plan.refusals));
                    }
                    let timestamp = crate::store::now_rfc3339();
                    let mut documents = Vec::with_capacity(plan.documents.len());
                    for (meta, folder) in plan.documents {
                        let statement = if meta.immutable {
                            None
                        } else {
                            Some(sign_statement(
                                &source,
                                &meta,
                                &target_fingerprint,
                                timestamp.clone(),
                            )?)
                        };
                        documents.push(PlannedDocument {
                            id: meta.id,
                            folder,
                            immutable: meta.immutable,
                            statement,
                        });
                    }
                    let record = MoveRecord {
                        operation_id: operation_id.to_string(),
                        source_identity: source.fingerprint.clone(),
                        target_identity: target_fingerprint.clone(),
                        subject: request.subject.clone(),
                        destination_parent: request.destination_parent.clone(),
                        folders: plan.folders,
                        documents,
                        status: MoveStatus::Pending,
                        destination_folders: Vec::new(),
                    };
                    journal.records.push(record.clone());
                    write_journal(&target_profile, &journal)?;
                    record
                }
            }
        };
        let total = record.documents.len();
        progress.set(0, total);
        let record = execute(
            &source,
            &source_profile,
            &target,
            &target_profile,
            record,
            &|done| progress.set(done, total),
        )?;
        Ok(result(MoveDisposition::Moved, identity, &record))
    }

    /// DET-PAP-392: finish every pending move before the library is served.
    pub(super) async fn recover_moves(&self) -> Result<(), MoveError> {
        let fingerprints: Vec<String> = self
            .list()
            .into_iter()
            .filter(|profile| profile.state == ProfileState::Established)
            .map(|profile| profile.fingerprint)
            .collect();
        for target_fingerprint in &fingerprints {
            let target_profile = profile_dir(&self.data_dir, target_fingerprint);
            let pending: Vec<MoveRecord> = read_journal(&target_profile)?
                .records
                .into_iter()
                .filter(|record| record.status == MoveStatus::Pending)
                .collect();
            for record in pending {
                if !fingerprints.contains(&record.source_identity) {
                    // The source is gone; its history went with it. Nothing
                    // can be staged, so leave the record for inspection.
                    continue;
                }
                let source = self.document_services_for(&record.source_identity).await?;
                let target = self.document_services_for(target_fingerprint).await?;
                let source_profile = profile_dir(&self.data_dir, &record.source_identity);
                execute(
                    &source,
                    &source_profile,
                    &target,
                    &target_profile,
                    record,
                    &|_| {},
                )?;
            }
        }
        Ok(())
    }
}

fn planned_path(folders: &[PlannedFolder], folder: &PlannedFolder) -> String {
    let mut names = vec![folder.name.clone()];
    let mut cursor = folder.parent;
    while let Some(index) = cursor {
        names.push(folders[index].name.clone());
        cursor = folders[index].parent;
    }
    names.reverse();
    names.join(" / ")
}

fn result(disposition: MoveDisposition, identity: ProfileView, record: &MoveRecord) -> MoveResult {
    MoveResult {
        disposition,
        identity,
        folder_id: match record.subject.kind {
            MoveSubjectKind::Folder => record.destination_folders.first().cloned(),
            MoveSubjectKind::Document => None,
        },
        documents: record.documents.iter().map(|d| d.id.clone()).collect(),
    }
}

/// REQ-PAP-393: the source signs the hand-over of one editable document.
fn sign_statement(
    source: &IdentityRuntime,
    meta: &DocumentMeta,
    target: &str,
    timestamp: String,
) -> Result<HandoverStatement, MoveError> {
    let origin = meta
        .handovers
        .first()
        .map(|statement| statement.from.clone())
        .unwrap_or_else(|| meta.node.clone());
    let maintainer = crate::handover::verify_chain(&meta.id, &origin, &meta.handovers)
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    if maintainer != source.fingerprint {
        return Err(StoreError::Corrupt(
            "this identity does not maintain the document it is moving".into(),
        )
        .into());
    }
    let previous = meta.handovers.last();
    let last = match source
        .ledger
        .latest_for(&meta.id)
        .map_err(|error| StoreError::Corrupt(error.to_string()))?
    {
        Some(entry) => LastPublication {
            version: Some(entry.display_version()),
            content_hash: Some(entry.content_hash),
        },
        None => LastPublication {
            version: previous.and_then(|statement| statement.last_version),
            content_hash: previous.and_then(|statement| statement.last_content_hash.clone()),
        },
    };
    HandoverStatement::sign(
        &source.identity,
        &meta.id,
        target,
        previous,
        last,
        timestamp,
    )
    .map_err(|error| StoreError::Corrupt(error.to_string()).into())
}

/// The target's meta for a moved document: everything the source had, with
/// the target as maintainer and, for editable work, the new statement.
fn moved_meta(mut meta: DocumentMeta, planned: &PlannedDocument, target: &str) -> DocumentMeta {
    if let Some(statement) = &planned.statement {
        meta.node = target.to_string();
        meta.handovers.push(statement.clone());
    }
    meta
}

fn already_moved(target: &DocumentStore, planned: &PlannedDocument) -> Result<bool, MoveError> {
    match target.read_meta(&planned.id) {
        Ok(meta) => match &planned.statement {
            Some(statement) => {
                if meta.handovers.last() == Some(statement) {
                    Ok(true)
                } else {
                    Err(StoreError::Corrupt(format!(
                        "the destination already holds a different document '{}'",
                        planned.id
                    ))
                    .into())
                }
            }
            None => Ok(true),
        },
        Err(StoreError::NotFound) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Carry out (or finish) one journalled move. Every step is idempotent.
fn execute(
    source: &IdentityRuntime,
    source_profile: &Path,
    target: &IdentityRuntime,
    target_profile: &Path,
    mut record: MoveRecord,
    progress: &dyn Fn(usize),
) -> Result<MoveRecord, MoveError> {
    // Folders: find or create each in plan order (parents first).
    let mut destination_folders: Vec<String> = Vec::with_capacity(record.folders.len());
    for folder in &record.folders {
        let parent = match folder.parent {
            None => record.destination_parent.clone(),
            Some(index) => Some(destination_folders[index].clone()),
        };
        let id = match target
            .folders
            .child_named(parent.as_deref(), &folder.name)?
        {
            Some(existing) => existing.id,
            None => target.folders.create(parent.as_deref(), &folder.name)?.id,
        };
        destination_folders.push(id);
    }
    record.destination_folders = destination_folders.clone();

    let staging_root = target_profile.join(MOVE_STAGING).join(&record.operation_id);
    let history_root = source_profile.join(HANDED_OVER).join(&record.operation_id);
    for (done, planned) in record.documents.iter().enumerate() {
        progress(done);
        let id = &planned.id;
        if !already_moved(&target.store, planned)? {
            let live = source.store.package_dir(id);
            let retired = history_root.join(id);
            let lock = source.store.lock_doc(id);
            let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let from = if fs::exists(&live)? {
                // Settle an interrupted undo step before its files travel.
                source.store.recover_history_locked(id)?;
                live.clone()
            } else if fs::exists(&retired)? {
                retired.clone()
            } else {
                return Err(StoreError::Corrupt(format!(
                    "document '{id}' is in neither identity; its move cannot finish"
                ))
                .into());
            };
            // 1. Stage the carried files in the target.
            let stage = DocumentStore::new(staging_root.clone(), target.fingerprint.clone())?;
            let staged = stage.package_dir(id);
            remove_dir(&staged)?;
            fs::create_dir_all(&staged)?;
            for name in CARRIED {
                match fs::read(from.join(name)) {
                    Ok(bytes) => fs::write(staged.join(name), bytes)?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            let meta: DocumentMeta = serde_json::from_slice(&fs::read(from.join("meta.json"))?)
                .map_err(|error| {
                    StoreError::Corrupt(format!("unreadable metadata for '{id}': {error}"))
                })?;
            let meta = moved_meta(meta, planned, &target.fingerprint);
            let json = serde_json::to_vec_pretty(&meta)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            fs::write(staged.join("meta.json"), json)?;
            fault("staged")?;
            // 2. Retire the source package to its history.
            if from == live {
                fs::create_dir_all(&history_root)?;
                fs::rename(&live, &retired)?;
                crate::library_fs::sync_path(&history_root)?;
            }
            fault("retired")?;
            // 3. Promote the staged package; only now does the target hold it.
            promote_package(&stage, &target.store, id).map_err(|error| match error {
                super::CopyError::Identity(error) => MoveError::Identity(error),
                super::CopyError::Store(error) => MoveError::Store(error),
            })?;
            fault("promoted")?;
        }
        // 4. Library bookkeeping on both sides; each step is repeatable.
        let folder = planned
            .folder
            .map(|index| destination_folders[index].clone())
            .or_else(|| record.destination_parent.clone());
        match target.folders.assign(id, folder.as_deref()) {
            Ok(()) | Err(FolderError::NoOp) => {}
            Err(error) => return Err(error.into()),
        }
        target.document_search.schedule_upsert(id.clone());
        source.folders.remove_document(id)?;
        source.document_search.schedule_delete(id.clone());
        let _ = source.exports.stop(id);
        crate::shield::store::move_document(source_profile, target_profile, id)
            .map_err(StoreError::Corrupt)?;
    }
    progress(record.documents.len());
    // Remove the moved source folders, deepest first, once they are empty.
    for folder in record.folders.iter().rev() {
        match source.folders.remove_empty(&folder.source_id, |document| {
            Ok(fs::exists(source.store.package_dir(document))?)
        }) {
            Ok(()) | Err(FolderError::NotFound) => {}
            Err(error) => return Err(error.into()),
        }
    }
    source.document_search.schedule_folder_refresh();
    target.document_search.schedule_folder_refresh();
    remove_dir(&staging_root)?;
    let mut journal = read_journal(target_profile)?;
    if let Some(stored) = journal
        .records
        .iter_mut()
        .find(|stored| stored.operation_id == record.operation_id)
    {
        stored.status = MoveStatus::Complete;
        stored.destination_folders = record.destination_folders.clone();
    }
    write_journal(target_profile, &journal)?;
    record.status = MoveStatus::Complete;
    Ok(record)
}
