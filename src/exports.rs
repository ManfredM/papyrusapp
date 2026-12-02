//! Maintained folder exports: which document keeps which file in which folder
//! current (SYS-PAP-067, DET-PAP-097).
//!
//! An arrangement is unsigned per-identity state beside the peer registry and
//! the share history — never part of the ledger, the canonical rendering, or
//! any transport payload (DD-073). It can only be established from a
//! chosen-folder delivery Papyrus itself completed, so a browser-supplied path
//! never becomes a write target.
//!
//! Nothing here ever removes a file from the user's folder. Stopping an
//! arrangement, deleting the document, or purging the record leaves whatever is
//! already in that folder exactly where it is.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::p2p::{read_json_or_default, write_json_atomic, P2pError};

pub const FILE_NAME: &str = "exports.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportState {
    /// The folder is kept up to date for this document.
    Active,
    /// The offer was made for this folder and declined; it is not asked again.
    Declined,
}

/// Why the most recent attempt did not update the file. A stable code the
/// client localizes (DD-064) — never server-composed prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFailureReason {
    /// The folder is gone, is not a folder, or cannot be reached.
    FolderUnavailable,
    /// The file there is no longer the one Papyrus wrote, so it was left alone.
    ForeignFile,
    /// The bytes could not be written or promoted.
    WriteFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportFailure {
    /// RFC 3339 time of the failed attempt.
    pub at: String,
    pub reason: ExportFailureReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportRecord {
    pub document: String,
    pub state: ExportState,
    /// Canonicalized absolute destination directory.
    pub directory: String,
    /// Exact final file name Papyrus wrote there — present exactly for `active`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// `ledger::content_hash` of the bytes last written to that file — present
    /// exactly for `active`. The whole authority for replacing the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// Signed zero-based per-document version those bytes carry — `active` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// RFC 3339 time the arrangement was established or last updated.
    pub at: String,
    /// Only the most recent failed attempt — `active` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<ExportFailure>,
}

impl ExportRecord {
    /// The file Papyrus maintains, or `None` for a declined record.
    pub fn maintained(&self) -> Option<(&str, &str, &str)> {
        match (self.state, self.file.as_deref(), self.hash.as_deref()) {
            (ExportState::Active, Some(file), Some(hash)) => {
                Some((self.directory.as_str(), file, hash))
            }
            _ => None,
        }
    }
}

/// A record whose state and fields disagree claims something the arrangement
/// cannot mean; it is rejected, never defaulted (DET-PAP-097).
fn validate_pairing(record: &ExportRecord) -> Result<(), P2pError> {
    if record.document.trim().is_empty() {
        return Err(P2pError::Invalid(
            "export record is missing its document id".into(),
        ));
    }
    if record.directory.trim().is_empty() {
        return Err(P2pError::Invalid(
            "export record is missing its destination directory".into(),
        ));
    }
    match record.state {
        ExportState::Active => {
            if record
                .file
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(P2pError::Invalid(
                    "active export record is missing the file it maintains".into(),
                ));
            }
            if record
                .hash
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(P2pError::Invalid(
                    "active export record is missing the fingerprint of the bytes it wrote".into(),
                ));
            }
            if record.version.is_none() {
                return Err(P2pError::Invalid(
                    "active export record is missing the version it wrote".into(),
                ));
            }
        }
        ExportState::Declined => {
            if record.file.is_some()
                || record.hash.is_some()
                || record.version.is_some()
                || record.failure.is_some()
            {
                return Err(P2pError::Invalid(
                    "declined export record maintains no file and cannot carry one".into(),
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct ExportStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl ExportStore {
    pub fn new(profile_dir: &Path) -> Self {
        Self {
            path: profile_dir.join(FILE_NAME),
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn load(&self) -> Result<Vec<ExportRecord>, P2pError> {
        let records = read_json_or_default::<Vec<ExportRecord>>(&self.path)?;
        for (position, record) in records.iter().enumerate() {
            validate_pairing(record)?;
            if records[..position]
                .iter()
                .any(|earlier| earlier.document == record.document)
            {
                return Err(P2pError::Invalid(format!(
                    "document '{}' has more than one export arrangement",
                    record.document
                )));
            }
        }
        Ok(records)
    }

    /// Replace this document's arrangement, whatever it was. Repointing to
    /// another folder and accepting after an earlier decline are the same
    /// operation — one document keeps at most one arrangement.
    fn upsert(&self, record: ExportRecord) -> Result<(), P2pError> {
        validate_pairing(&record)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("export store lock poisoned".into()))?;
        let mut records = self.load()?;
        records.retain(|existing| existing.document != record.document);
        records.push(record);
        write_json_atomic(&self.path, &records)
    }

    pub fn arm(
        &self,
        document: &str,
        directory: &str,
        file: &str,
        hash: &str,
        version: u64,
    ) -> Result<(), P2pError> {
        self.upsert(ExportRecord {
            document: document.to_string(),
            state: ExportState::Active,
            directory: directory.to_string(),
            file: Some(file.to_string()),
            hash: Some(hash.to_string()),
            version: Some(version),
            at: crate::store::now_rfc3339(),
            failure: None,
        })
    }

    pub fn decline(&self, document: &str, directory: &str) -> Result<(), P2pError> {
        self.upsert(ExportRecord {
            document: document.to_string(),
            state: ExportState::Declined,
            directory: directory.to_string(),
            file: None,
            hash: None,
            version: None,
            at: crate::store::now_rfc3339(),
            failure: None,
        })
    }

    /// Stop maintaining the folder. The file already there stays where it is.
    pub fn stop(&self, document: &str) -> Result<(), P2pError> {
        self.purge_document(document)
    }

    pub fn for_document(&self, document: &str) -> Result<Option<ExportRecord>, P2pError> {
        Ok(self
            .load()?
            .into_iter()
            .find(|record| record.document == document))
    }

    pub fn all(&self) -> Result<Vec<ExportRecord>, P2pError> {
        self.load()
    }

    /// Record that the maintained file now holds these bytes.
    ///
    /// A document without an active arrangement is a deliberate no-op rather
    /// than an error or a re-creation: the only way to get here is that the
    /// user stopped the arrangement while this publication was being written,
    /// and resurrecting what they just removed would be worse than forgetting
    /// one successful write.
    pub fn record_success(&self, document: &str, hash: &str, version: u64) -> Result<(), P2pError> {
        self.update_active(document, |record| {
            record.hash = Some(hash.to_string());
            record.version = Some(version);
            record.at = crate::store::now_rfc3339();
            record.failure = None;
        })
    }

    /// Record why the most recent attempt did not write. The arrangement stays
    /// active: an ejected drive or a hand-edited file is a condition to report,
    /// not a reason to silently forget where the document belongs.
    pub fn record_failure(
        &self,
        document: &str,
        reason: ExportFailureReason,
    ) -> Result<(), P2pError> {
        self.update_active(document, |record| {
            record.failure = Some(ExportFailure {
                at: crate::store::now_rfc3339(),
                reason,
            });
        })
    }

    fn update_active(
        &self,
        document: &str,
        change: impl FnOnce(&mut ExportRecord),
    ) -> Result<(), P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("export store lock poisoned".into()))?;
        let mut records = self.load()?;
        let Some(record) = records
            .iter_mut()
            .find(|record| record.document == document && record.state == ExportState::Active)
        else {
            return Ok(());
        };
        change(record);
        let updated = record.clone();
        validate_pairing(&updated)?;
        write_json_atomic(&self.path, &records)
    }

    /// Forget this document's arrangement. Permanent deletion removes what
    /// Papyrus remembered, never the user's own file (REQ-PAP-125).
    pub fn purge_document(&self, document: &str) -> Result<(), P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("export store lock poisoned".into()))?;
        let mut records = self.load()?;
        let before = records.len();
        records.retain(|record| record.document != document);
        if records.len() != before {
            write_json_atomic(&self.path, &records)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_fs as fs;
    use tempfile::TempDir;

    const HASH: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    /// UT-PAP-111 (traces to DET-PAP-097): every documented field survives the
    /// round trip, asserted one field at a time — a silently dropped field
    /// presents as an absent/zero value no whole-struct check can catch.
    #[test]
    fn ut_pap_111_arrangements_round_trip_every_field() {
        let dir = TempDir::new().unwrap();
        let store = ExportStore::new(dir.path());
        store
            .arm("doc-a", "/tmp/project folder", "Report.html", HASH, 3)
            .unwrap();
        store
            .record_failure("doc-a", ExportFailureReason::ForeignFile)
            .unwrap();

        let record = ExportStore::new(dir.path())
            .for_document("doc-a")
            .unwrap()
            .expect("arrangement");
        assert_eq!(record.document, "doc-a", "active: document");
        assert_eq!(record.state, ExportState::Active, "active: state");
        assert_eq!(record.directory, "/tmp/project folder", "active: directory");
        assert_eq!(record.file.as_deref(), Some("Report.html"), "active: file");
        assert_eq!(record.hash.as_deref(), Some(HASH), "active: hash");
        assert_eq!(record.version, Some(3), "active: version");
        assert!(!record.at.is_empty(), "active: at");
        let failure = record.failure.as_ref().expect("active: failure");
        assert_eq!(
            failure.reason,
            ExportFailureReason::ForeignFile,
            "active: failure reason"
        );
        assert!(!failure.at.is_empty(), "active: failure time");

        // Boundary sub-case: version 0 survives as zero, not as absent.
        store
            .arm("doc-zero", "/tmp/f", "Zero.html", HASH, 0)
            .unwrap();
        let zero = store.for_document("doc-zero").unwrap().unwrap();
        assert_eq!(zero.version, Some(0), "zero: version survives as zero");

        // Declined sub-case: the maintained fields stay absent, not empty.
        store.decline("doc-b", "/tmp/other").unwrap();
        let declined = ExportStore::new(dir.path())
            .for_document("doc-b")
            .unwrap()
            .expect("decline");
        assert_eq!(declined.state, ExportState::Declined, "declined: state");
        assert_eq!(declined.directory, "/tmp/other", "declined: directory");
        assert_eq!(declined.file, None, "declined: file stays absent");
        assert_eq!(declined.hash, None, "declined: hash stays absent");
        assert_eq!(declined.version, None, "declined: version stays absent");
        assert_eq!(declined.failure, None, "declined: failure stays absent");
        assert!(
            declined.maintained().is_none(),
            "declined: maintains nothing"
        );

        let raw = fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        assert!(
            !raw.contains("null"),
            "absent options are omitted, not null"
        );
    }

    /// UT-PAP-111: state/field pairings that claim something the arrangement
    /// cannot mean are explicit errors on load — never defaulted.
    #[test]
    fn ut_pap_111_invalid_pairings_fail_closed() {
        let dir = TempDir::new().unwrap();
        for hostile in [
            // active without the file it maintains
            r#"[{"document":"d","state":"active","directory":"/tmp","hash":"HASH","version":1,"at":"t"}]"#,
            // active without the fingerprint that authorizes replacement
            r#"[{"document":"d","state":"active","directory":"/tmp","file":"D.html","version":1,"at":"t"}]"#,
            // active without the version it wrote
            r#"[{"document":"d","state":"active","directory":"/tmp","file":"D.html","hash":"HASH","at":"t"}]"#,
            // declined carrying a maintained file
            r#"[{"document":"d","state":"declined","directory":"/tmp","file":"D.html","at":"t"}]"#,
            // no destination at all
            r#"[{"document":"d","state":"declined","directory":"  ","at":"t"}]"#,
            // two arrangements for one document
            r#"[{"document":"d","state":"declined","directory":"/tmp","at":"t"},{"document":"d","state":"declined","directory":"/other","at":"t"}]"#,
        ] {
            fs::write(dir.path().join(FILE_NAME), hostile.replace("HASH", HASH)).unwrap();
            assert!(
                ExportStore::new(dir.path()).all().is_err(),
                "hostile record must not load: {hostile}"
            );
        }
    }

    /// UT-PAP-111: arm/repoint/decline/stop/purge keep exactly one record per
    /// document, profiles stay isolated, a failed write keeps the previous file
    /// intact, and nothing in the destination folder is ever removed.
    #[test]
    fn ut_pap_111_lifecycle_isolation_and_atomicity() {
        let dir = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        let folder = TempDir::new().unwrap();
        let store = ExportStore::new(dir.path());
        assert!(
            store.for_document("doc-a").unwrap().is_none(),
            "missing file means no arrangements"
        );

        // A real file in the destination folder: no store operation may touch it.
        let kept = folder.path().join("Report.html");
        fs::write(&kept, b"the user's file").unwrap();
        let folder_path = folder.path().to_string_lossy().to_string();

        store.decline("doc-a", &folder_path).unwrap();
        store
            .arm("doc-a", &folder_path, "Report.html", HASH, 0)
            .unwrap();
        assert_eq!(
            store.all().unwrap().len(),
            1,
            "accepting replaces a decline"
        );
        assert_eq!(
            store.for_document("doc-a").unwrap().unwrap().state,
            ExportState::Active
        );

        store
            .arm("doc-a", "/tmp/elsewhere", "Report.html", HASH, 1)
            .unwrap();
        let repointed = store.for_document("doc-a").unwrap().unwrap();
        assert_eq!(store.all().unwrap().len(), 1, "repointing replaces");
        assert_eq!(repointed.directory, "/tmp/elsewhere", "repointed directory");
        assert_eq!(repointed.version, Some(1), "repointed version");

        store
            .record_failure("doc-a", ExportFailureReason::FolderUnavailable)
            .unwrap();
        assert!(store
            .for_document("doc-a")
            .unwrap()
            .unwrap()
            .failure
            .is_some());
        store.record_success("doc-a", "ff", 2).unwrap();
        let after = store.for_document("doc-a").unwrap().unwrap();
        assert_eq!(
            after.hash.as_deref(),
            Some("ff"),
            "success updates the hash"
        );
        assert_eq!(after.version, Some(2), "success updates the version");
        assert_eq!(after.failure, None, "success clears the stored failure");
        assert_eq!(after.state, ExportState::Active, "success keeps it active");

        // A document without an arrangement is a no-op, never a resurrection.
        store.record_success("never-armed", "ff", 1).unwrap();
        store
            .record_failure("never-armed", ExportFailureReason::WriteFailed)
            .unwrap();
        assert!(store.for_document("never-armed").unwrap().is_none());

        store.decline("doc-b", "/tmp/second").unwrap();
        assert!(
            ExportStore::new(other.path()).all().unwrap().is_empty(),
            "profiles do not share arrangements"
        );

        // Injected failure: make the directory read-only so writing a temp file
        // fails and the existing file must stay byte-identical.
        let before = fs::read(dir.path().join(FILE_NAME)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
            let err = store.decline("doc-c", "/tmp/third").is_err();
            fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(err);
        }
        assert_eq!(
            fs::read(dir.path().join(FILE_NAME)).unwrap(),
            before,
            "failed write leaves the previous arrangements byte-identical"
        );

        store.stop("doc-a").unwrap();
        assert!(
            store.for_document("doc-a").unwrap().is_none(),
            "stop removes"
        );
        assert_eq!(store.all().unwrap().len(), 1, "other documents keep theirs");
        store.purge_document("doc-a").unwrap();
        store.purge_document("never-armed").unwrap();
        assert_eq!(store.all().unwrap().len(), 1, "repeat purges are no-ops");

        assert_eq!(
            fs::read(&kept).unwrap(),
            b"the user's file",
            "no store operation touches a file in the user's folder"
        );
    }
}
