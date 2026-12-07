//! Crash-safe cross-profile document projection (REQ-PAP-288 / DET-PAP-283).

use crate::library_fs as fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use serde::{Deserialize, Serialize};

use crate::store::{
    Document, DocumentMeta, DocumentPedigree, DocumentStore, PedigreeParent, PedigreeRoot,
    StoreError, VersionToken,
};

use super::{
    lifecycle::{atomic_write_owner_only, profile_dir, validate_fingerprint},
    IdentitiesError, IdentityRegistry, ProfileState, ProfileView,
};

const JOURNAL_VERSION: u8 = 1;
const COPY_JOURNAL: &str = "copy-journal.json";
const COPY_STAGING: &str = ".copy-staging";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CopyDisposition {
    Created,
    Existing,
}

#[derive(Debug, Serialize)]
pub struct CopyDocumentResult {
    pub disposition: CopyDisposition,
    pub identity: ProfileView,
    pub document: DocumentMeta,
}

#[derive(Debug)]
pub enum CopyError {
    Identity(IdentitiesError),
    Store(StoreError),
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Identity(error) => error.fmt(formatter),
            Self::Store(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for CopyError {}

impl From<IdentitiesError> for CopyError {
    fn from(error: IdentitiesError) -> Self {
        Self::Identity(error)
    }
}

impl From<StoreError> for CopyError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<io::Error> for CopyError {
    fn from(error: io::Error) -> Self {
        Self::Store(StoreError::Io(error))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CopyStatus {
    Pending,
    Complete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopyRecord {
    operation_id: String,
    source_identity: String,
    source_id: String,
    source_token: String,
    target_identity: String,
    destination_id: String,
    status: CopyStatus,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CopyJournal {
    version: u8,
    records: Vec<CopyRecord>,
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

fn journal_path(profile: &Path) -> PathBuf {
    profile.join(COPY_JOURNAL)
}

fn read_journal(profile: &Path) -> Result<CopyJournal, CopyError> {
    let path = journal_path(profile);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(CopyJournal {
                version: JOURNAL_VERSION,
                records: Vec::new(),
            })
        }
        Err(error) => return Err(error.into()),
    };
    let journal: CopyJournal = serde_json::from_slice(&bytes).map_err(|error| {
        CopyError::Identity(IdentitiesError::Corrupt(format!(
            "cannot read cross-identity copy journal: {error}"
        )))
    })?;
    if journal.version != JOURNAL_VERSION {
        return Err(IdentitiesError::Corrupt(format!(
            "unsupported cross-identity copy journal version {}",
            journal.version
        ))
        .into());
    }
    Ok(journal)
}

fn write_journal(profile: &Path, journal: &CopyJournal) -> Result<(), CopyError> {
    let bytes = serde_json::to_vec_pretty(journal).map_err(|error| {
        CopyError::Identity(IdentitiesError::Corrupt(format!(
            "cannot encode cross-identity copy journal: {error}"
        )))
    })?;
    atomic_write_owner_only(&journal_path(profile), &bytes)?;
    Ok(())
}

fn sync_package(package: &Path) -> io::Result<()> {
    for entry in fs::read_dir(package)? {
        let path = entry?.path();
        if path.is_file() {
            crate::library_fs::sync_path(path)?;
        }
    }
    crate::library_fs::sync_path(package)
}

// REQ-PAP-355 / DET-PAP-348 (issue #1005): the rename enrolls a summary job
// and wakes the worker before it lands. Holding the destination document lock
// makes the worker's locked read wait for the package instead of finding
// nothing and dropping the job.
pub(crate) fn promote_package(
    stage: &DocumentStore,
    target: &DocumentStore,
    id: &str,
) -> Result<(), CopyError> {
    let lock = target.lock_doc(id);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let staged = stage.dir(id);
    let destination = target.dir(id);
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("destination document has no parent"))?;
    fs::create_dir_all(parent)?;
    sync_package(&staged)?;
    fs::rename(&staged, &destination)?;
    crate::library_fs::sync_path(parent)?;
    Ok(())
}

fn remove_staging(path: &Path) -> Result<(), CopyError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn recover_copy_staging(
    data_dir: &Path,
    profiles: &[super::ProfileRecord],
) -> Result<(), IdentitiesError> {
    for profile in profiles {
        let staging = profile_dir(data_dir, &profile.fingerprint).join(COPY_STAGING);
        // REQ-PAP-346: optional crash cleanup must not prevent read-only startup.
        if !fs::exists(&staging)? {
            continue;
        }
        match fs::ensure_write(&staging) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(error) => return Err(error.into()),
        }
        match fs::remove_dir_all(&staging) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn parent_and_root(source: &Document) -> (PedigreeParent, PedigreeRoot) {
    let snapshot_hash = crate::ledger::content_hash(source.body_html.as_bytes());
    let parent = PedigreeParent {
        document_id: source.meta.id.clone(),
        node: source.meta.node.clone(),
        title: source.meta.title.clone(),
        content_hash: snapshot_hash.clone(),
    };
    let root = source
        .meta
        .pedigree
        .as_ref()
        .map(|pedigree| pedigree.root.clone())
        .unwrap_or(PedigreeRoot {
            line: None,
            node: source.meta.node.clone(),
            document_id: source.meta.id.clone(),
            version: None,
            content_hash: snapshot_hash,
        });
    (parent, root)
}

fn staged_authored_copy(
    store: &DocumentStore,
    id: &str,
    source: &Document,
    design_css: &str,
) -> Result<DocumentMeta, StoreError> {
    let (parent, root) = parent_and_root(source);
    let now = crate::store::now_rfc3339();
    let body = crate::tools::anchor(&crate::share::authored_html(&source.body_html));
    let inherited_locks =
        crate::reader_access::extract_inherited_locks(&body, &source.meta.inherited_locks);
    let meta = DocumentMeta {
        handovers: Vec::new(),
        inherited_locks,
        id: id.to_string(),
        node: store.node_fingerprint().to_string(),
        title: format!("Copy of {}", source.meta.title),
        design: source.meta.design.clone(),
        created: now.clone(),
        modified: now.clone(),
        archived: false,
        immutable: false,
        pedigree: Some(DocumentPedigree {
            schema: 1,
            relation: "clone".into(),
            parent: Some(parent),
            root,
            recorded_at: now,
        }),
        waiting_drop: None,
        returned_drop: None,
    };
    store.write_document(&meta, &body, design_css)?;
    Ok(meta)
}

fn matching_authored_copy(document: &Document, source: &Document, target: &str) -> bool {
    let (parent, root) = parent_and_root(source);
    let expected_body = crate::tools::anchor(&crate::share::authored_html(&source.body_html));
    let expected_locks =
        crate::reader_access::extract_inherited_locks(&expected_body, &source.meta.inherited_locks);
    document.meta.node == target
        && document.meta.title == format!("Copy of {}", source.meta.title)
        && document.meta.design == source.meta.design
        && !document.meta.archived
        && !document.meta.immutable
        && document.body_html == expected_body
        && document.meta.inherited_locks == expected_locks
        && document.meta.pedigree.as_ref().is_some_and(|pedigree| {
            pedigree.schema == 1
                && pedigree.relation == "clone"
                && pedigree.parent.as_ref() == Some(&parent)
                && pedigree.root == root
        })
}

impl IdentityRegistry {
    /// Copy one coherent source snapshot into another established profile
    /// without selecting it or importing any profile/package sidecars.
    pub async fn copy_document(
        &self,
        source_id: &str,
        target_fingerprint: &str,
        operation_id: &str,
        expected: &VersionToken,
        design_css: &str,
    ) -> Result<CopyDocumentResult, CopyError> {
        let target_fingerprint = validate_fingerprint(target_fingerprint)?;
        if !valid_operation_id(operation_id) {
            return Err(IdentitiesError::Invalid(
                "copy operation_id must be a lowercase UUID".into(),
            )
            .into());
        }

        let source_owner = self.document_owner(source_id).await?;
        let source_runtime = source_owner.runtime.clone();
        let _operation = self.gate.read().await;
        if source_runtime.fingerprint == target_fingerprint {
            return Err(IdentitiesError::Conflict(
                "the destination identity must differ from the document owner".into(),
            )
            .into());
        }
        let target_record = {
            let index = self.index.lock().expect("index lock poisoned");
            index
                .profiles
                .iter()
                .find(|profile| profile.fingerprint == target_fingerprint)
                .cloned()
                .ok_or_else(|| IdentitiesError::NotFound(target_fingerprint.clone()))?
        };
        if target_record.state != ProfileState::Established {
            return Err(
                IdentitiesError::Conflict("the destination identity is retiring".into()).into(),
            );
        }
        let identity = self
            .list()
            .into_iter()
            .find(|profile| profile.fingerprint == target_fingerprint)
            .ok_or_else(|| IdentitiesError::NotFound(target_fingerprint.clone()))?;

        let source_guard = source_runtime.store.lock_doc(source_id);
        let _source_held = source_guard.lock().unwrap_or_else(PoisonError::into_inner);
        let source = source_runtime.store.read(source_id)?;
        let current = VersionToken::derive(&source.meta, &source.body_html);
        if &current != expected {
            return Err(StoreError::VersionMismatch {
                current: Box::new(current),
            }
            .into());
        }

        let _copy_held = self
            .copy_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let target_profile = profile_dir(&self.data_dir, &target_fingerprint);
        let target_store =
            DocumentStore::new(target_profile.join("documents"), target_fingerprint.clone())?;

        if source.meta.immutable {
            let root = source
                .meta
                .pedigree
                .as_ref()
                .map(|pedigree| pedigree.root.clone())
                .ok_or_else(|| StoreError::Corrupt("immutable source has no pedigree".into()))?;
            for meta in target_store.list()? {
                if meta.immutable
                    && meta
                        .pedigree
                        .as_ref()
                        .is_some_and(|pedigree| pedigree.root == root)
                {
                    return Ok(CopyDocumentResult {
                        disposition: CopyDisposition::Existing,
                        identity,
                        document: meta,
                    });
                }
            }
            let staging = target_profile.join(COPY_STAGING).join(operation_id);
            remove_staging(&staging)?;
            let stage_store = DocumentStore::new(staging.clone(), target_fingerprint.clone())?;
            let artifact = source.source_html.as_deref().ok_or_else(|| {
                StoreError::Corrupt("immutable source has no received artifact".into())
            })?;
            let meta = stage_store.import_received(
                artifact.as_bytes(),
                &source.meta.design,
                design_css,
            )?;
            promote_package(&stage_store, &target_store, &meta.id)?;
            remove_staging(&staging)?;
            return Ok(CopyDocumentResult {
                disposition: CopyDisposition::Created,
                identity,
                document: meta,
            });
        }

        let source_token = expected.encode();
        let mut journal = read_journal(&target_profile)?;
        let record_index = journal
            .records
            .iter()
            .position(|record| record.operation_id == operation_id);
        let (record_index, destination_id, replay) = if let Some(index) = record_index {
            let record = &journal.records[index];
            if record.source_identity != source_runtime.fingerprint
                || record.source_id != source_id
                || record.source_token != source_token
                || record.target_identity != target_fingerprint
            {
                return Err(IdentitiesError::Conflict(
                    "copy operation_id was already used for a different request".into(),
                )
                .into());
            }
            (index, record.destination_id.clone(), true)
        } else {
            let mut id = target_store.mint_id();
            while target_store.dir(&id).exists() {
                id = target_store.mint_id();
            }
            journal.records.push(CopyRecord {
                operation_id: operation_id.to_string(),
                source_identity: source_runtime.fingerprint.clone(),
                source_id: source_id.to_string(),
                source_token,
                target_identity: target_fingerprint.clone(),
                destination_id: id.clone(),
                status: CopyStatus::Pending,
            });
            write_journal(&target_profile, &journal)?;
            (journal.records.len() - 1, id, false)
        };

        match target_store.read(&destination_id) {
            Ok(existing) if matching_authored_copy(&existing, &source, &target_fingerprint) => {
                if journal.records[record_index].status != CopyStatus::Complete {
                    journal.records[record_index].status = CopyStatus::Complete;
                    write_journal(&target_profile, &journal)?;
                }
                return Ok(CopyDocumentResult {
                    disposition: CopyDisposition::Existing,
                    identity,
                    document: existing.meta,
                });
            }
            Ok(_) => {
                return Err(IdentitiesError::Corrupt(
                    "copy journal destination does not match its source snapshot".into(),
                )
                .into())
            }
            Err(StoreError::NotFound) => {
                if journal.records[record_index].status == CopyStatus::Complete {
                    return Err(IdentitiesError::Corrupt(
                        "completed copy journal record has no destination package".into(),
                    )
                    .into());
                }
            }
            Err(error) => return Err(error.into()),
        }

        let staging = target_profile.join(COPY_STAGING).join(operation_id);
        remove_staging(&staging)?;
        let stage_store = DocumentStore::new(staging.clone(), target_fingerprint.clone())?;
        let meta = staged_authored_copy(&stage_store, &destination_id, &source, design_css)?;
        source_runtime
            .store
            .copy_usage(source_id, &stage_store, &destination_id)?;
        promote_package(&stage_store, &target_store, &destination_id)?;
        remove_staging(&staging)?;
        journal.records[record_index].status = CopyStatus::Complete;
        write_journal(&target_profile, &journal)?;
        Ok(CopyDocumentResult {
            disposition: if replay {
                CopyDisposition::Existing
            } else {
                CopyDisposition::Created
            },
            identity,
            document: meta,
        })
    }
}
