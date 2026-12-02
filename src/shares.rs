//! Device-local share history: which signed version left this identity, on
//! which channel, to whom (SYS-PAP-063, DET-PAP-090).
//!
//! Records are unsigned per-identity state beside the peer registry — never
//! part of the ledger, the canonical rendering, or any transport payload
//! (DD-067). Each channel stores only what it truthfully knows: a peer
//! fingerprint after the receiver's acknowledgement, a download's destination
//! directory after atomic promotion, or nothing beyond version and time for a
//! prepared email.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::p2p::{read_json_or_default, validate_fingerprint, write_json_atomic, P2pError};

pub const FILE_NAME: &str = "shares.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShareChannel {
    Peer,
    Email,
    Download,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShareRecord {
    pub channel: ShareChannel,
    pub document: String,
    /// Signed zero-based per-document version of the delivered artifact.
    pub version: u64,
    /// Internal ledger index of the delivered artifact.
    pub index: u64,
    /// RFC 3339 delivery time.
    pub at: String,
    /// Full identity fingerprint — present exactly for `peer` records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// Canonicalized destination directory — present exactly for `download`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

/// A record whose channel and fields disagree asserts something no channel
/// can truthfully know; it is rejected, never defaulted (DET-PAP-090).
fn validate_pairing(record: &ShareRecord) -> Result<(), P2pError> {
    if record.document.trim().is_empty() {
        return Err(P2pError::Invalid(
            "share record is missing its document id".into(),
        ));
    }
    match record.channel {
        ShareChannel::Peer => {
            let Some(peer) = record.peer.as_deref() else {
                return Err(P2pError::Invalid(
                    "peer share record is missing the recipient fingerprint".into(),
                ));
            };
            validate_fingerprint(peer)?;
            if record.directory.is_some() {
                return Err(P2pError::Invalid(
                    "peer share record cannot carry a directory".into(),
                ));
            }
        }
        ShareChannel::Email => {
            if record.peer.is_some() || record.directory.is_some() {
                return Err(P2pError::Invalid(
                    "email share record asserts preparation only and cannot carry a recipient or directory".into(),
                ));
            }
        }
        ShareChannel::Download => {
            if record
                .directory
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err(P2pError::Invalid(
                    "download share record is missing its destination directory".into(),
                ));
            }
            if record.peer.is_some() {
                return Err(P2pError::Invalid(
                    "download share record cannot carry a peer fingerprint".into(),
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct ShareStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl ShareStore {
    pub fn new(profile_dir: &Path) -> Self {
        Self {
            path: profile_dir.join(FILE_NAME),
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn load(&self) -> Result<Vec<ShareRecord>, P2pError> {
        let records = read_json_or_default::<Vec<ShareRecord>>(&self.path)?;
        for record in &records {
            validate_pairing(record)?;
        }
        Ok(records)
    }

    fn append(&self, record: ShareRecord) -> Result<(), P2pError> {
        validate_pairing(&record)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("share store lock poisoned".into()))?;
        let mut records = self.load()?;
        records.push(record);
        write_json_atomic(&self.path, &records)
    }

    pub fn record_peer(
        &self,
        document: &str,
        version: u64,
        index: u64,
        fingerprint: &str,
    ) -> Result<(), P2pError> {
        self.append(ShareRecord {
            channel: ShareChannel::Peer,
            document: document.to_string(),
            version,
            index,
            at: crate::store::now_rfc3339(),
            peer: Some(fingerprint.to_string()),
            directory: None,
        })
    }

    pub fn record_peer_once(
        &self,
        document: &str,
        version: u64,
        index: u64,
        fingerprint: &str,
    ) -> Result<(), P2pError> {
        let records = self.load()?;
        if records.iter().any(|record| {
            record.channel == ShareChannel::Peer
                && record.document == document
                && record.version == version
                && record.peer.as_deref() == Some(fingerprint)
        }) {
            return Ok(());
        }
        self.record_peer(document, version, index, fingerprint)
    }

    pub fn record_download(
        &self,
        document: &str,
        version: u64,
        index: u64,
        directory: &str,
    ) -> Result<(), P2pError> {
        self.append(ShareRecord {
            channel: ShareChannel::Download,
            document: document.to_string(),
            version,
            index,
            at: crate::store::now_rfc3339(),
            peer: None,
            directory: Some(directory.to_string()),
        })
    }

    pub fn record_email(&self, document: &str, version: u64, index: u64) -> Result<(), P2pError> {
        self.append(ShareRecord {
            channel: ShareChannel::Email,
            document: document.to_string(),
            version,
            index,
            at: crate::store::now_rfc3339(),
            peer: None,
            directory: None,
        })
    }

    /// The complete append-ordered history for this identity.
    pub fn all(&self) -> Result<Vec<ShareRecord>, P2pError> {
        self.load()
    }

    /// Remove one document's records. Permanent document deletion deletes what
    /// Papyrus remembered about sharing it — a record without its document
    /// cannot tell the user what was shared (REQ-PAP-118).
    pub fn purge_document(&self, document: &str) -> Result<(), P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("share store lock poisoned".into()))?;
        let mut records = self.load()?;
        let before = records.len();
        records.retain(|record| record.document != document);
        if records.len() != before {
            write_json_atomic(&self.path, &records)?;
        }
        Ok(())
    }

    /// Append-ordered history of one document's outbound deliveries.
    pub fn for_document(&self, document: &str) -> Result<Vec<ShareRecord>, P2pError> {
        Ok(self
            .load()?
            .into_iter()
            .filter(|record| record.document == document)
            .collect())
    }

    /// Append-ordered history of everything delivered to one saved peer.
    pub fn for_peer(&self, fingerprint: &str) -> Result<Vec<ShareRecord>, P2pError> {
        validate_fingerprint(fingerprint)?;
        Ok(self
            .load()?
            .into_iter()
            .filter(|record| record.peer.as_deref() == Some(fingerprint))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_fs as fs;
    use tempfile::TempDir;

    fn fingerprint() -> String {
        "ab".repeat(32)
    }

    /// UT-PAP-104 (traces to DET-PAP-090): every documented field survives the
    /// round trip, asserted one field at a time — a silently dropped field
    /// would present as a zero/absent value no whole-struct check can catch.
    #[test]
    fn ut_pap_104_records_round_trip_every_field() {
        let dir = TempDir::new().unwrap();
        let store = ShareStore::new(dir.path());
        store
            .append(ShareRecord {
                channel: ShareChannel::Peer,
                document: "doc-a".into(),
                version: 3,
                index: 17,
                at: "2026-07-22T10:00:00Z".into(),
                peer: Some(fingerprint()),
                directory: None,
            })
            .unwrap();
        store
            .append(ShareRecord {
                channel: ShareChannel::Email,
                document: "doc-a".into(),
                version: 4,
                index: 18,
                at: "2026-07-22T10:01:00Z".into(),
                peer: None,
                directory: None,
            })
            .unwrap();
        store
            .append(ShareRecord {
                channel: ShareChannel::Download,
                document: "doc-b".into(),
                version: 1,
                index: 19,
                at: "2026-07-22T10:02:00Z".into(),
                peer: None,
                directory: Some("/tmp/chosen folder".into()),
            })
            .unwrap();

        let reloaded = ShareStore::new(dir.path()).load().unwrap();
        assert_eq!(reloaded.len(), 3, "record count");
        let peer = &reloaded[0];
        assert_eq!(peer.channel, ShareChannel::Peer, "peer: channel");
        assert_eq!(peer.document, "doc-a", "peer: document");
        assert_eq!(peer.version, 3, "peer: version");
        assert_eq!(peer.index, 17, "peer: index");
        assert_eq!(peer.at, "2026-07-22T10:00:00Z", "peer: at");
        assert_eq!(
            peer.peer.as_deref(),
            Some(fingerprint().as_str()),
            "peer: fingerprint"
        );
        assert_eq!(peer.directory, None, "peer: directory stays absent");
        let email = &reloaded[1];
        assert_eq!(email.channel, ShareChannel::Email, "email: channel");
        assert_eq!(email.document, "doc-a", "email: document");
        assert_eq!(email.version, 4, "email: version");
        assert_eq!(email.index, 18, "email: index");
        assert_eq!(email.at, "2026-07-22T10:01:00Z", "email: at");
        assert_eq!(email.peer, None, "email: peer stays absent");
        assert_eq!(email.directory, None, "email: directory stays absent");
        let download = &reloaded[2];
        assert_eq!(
            download.channel,
            ShareChannel::Download,
            "download: channel"
        );
        assert_eq!(download.document, "doc-b", "download: document");
        assert_eq!(download.version, 1, "download: version");
        assert_eq!(download.index, 19, "download: index");
        assert_eq!(download.at, "2026-07-22T10:02:00Z", "download: at");
        assert_eq!(download.peer, None, "download: peer stays absent");
        assert_eq!(
            download.directory.as_deref(),
            Some("/tmp/chosen folder"),
            "download: directory"
        );
        // The serialized form omits absent options rather than writing null.
        let raw = fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        assert!(
            !raw.contains("null"),
            "absent options are omitted, not null"
        );

        // Boundary sub-case: version 0 / index 0 survive as written.
        store.record_peer("doc-zero", 0, 0, &fingerprint()).unwrap();
        let zero = ShareStore::new(dir.path()).load().unwrap().pop().unwrap();
        assert_eq!(zero.version, 0, "zero: version survives as zero");
        assert_eq!(zero.index, 0, "zero: index survives as zero");
        assert!(!zero.at.is_empty(), "zero: recording stamps a time");
    }

    /// UT-PAP-104: channel/field pairings that assert something the channel
    /// cannot know are explicit errors on both write and load — never
    /// defaulted (DET-PAP-090).
    #[test]
    fn ut_pap_104_invalid_pairings_fail_closed() {
        let dir = TempDir::new().unwrap();
        let store = ShareStore::new(dir.path());
        assert!(store.record_peer("doc", 0, 0, "not-a-fingerprint").is_err());
        assert!(store.record_download("doc", 0, 0, "  ").is_err());
        assert!(store.record_peer("", 0, 0, &fingerprint()).is_err());
        assert!(
            ShareStore::new(dir.path()).load().unwrap().is_empty(),
            "a rejected record writes nothing"
        );

        for hostile in [
            // peer without a fingerprint
            r#"[{"channel":"peer","document":"d","version":1,"index":1,"at":"t"}]"#,
            // email with a recipient it cannot know
            r#"[{"channel":"email","document":"d","version":1,"index":1,"at":"t","peer":"REPLACE"}]"#,
            // download without its destination
            r#"[{"channel":"download","document":"d","version":1,"index":1,"at":"t"}]"#,
        ] {
            let contents = hostile.replace("REPLACE", &fingerprint());
            fs::write(dir.path().join(FILE_NAME), contents).unwrap();
            let loaded = ShareStore::new(dir.path()).load();
            assert!(loaded.is_err(), "hostile pairing must not load: {hostile}");
        }
    }

    /// UT-PAP-104: append order, resend-appends, per-profile isolation, and
    /// atomic persistence under an injected write failure.
    #[test]
    fn ut_pap_104_append_order_isolation_and_atomicity() {
        let dir = TempDir::new().unwrap();
        let other = TempDir::new().unwrap();
        let store = ShareStore::new(dir.path());
        assert!(
            store.for_document("doc-a").unwrap().is_empty(),
            "missing file is empty history"
        );

        store.record_peer("doc-a", 0, 0, &fingerprint()).unwrap();
        store.record_email("doc-a", 0, 0).unwrap();
        store.record_peer("doc-a", 0, 0, &fingerprint()).unwrap(); // resend appends
        store
            .record_download("doc-b", 0, 1, "/tmp/somewhere")
            .unwrap();
        let history = store.for_document("doc-a").unwrap();
        assert_eq!(history.len(), 3, "resend appended a second peer record");
        assert_eq!(history[0].channel, ShareChannel::Peer);
        assert_eq!(history[1].channel, ShareChannel::Email);
        assert_eq!(history[2].channel, ShareChannel::Peer);
        let to_peer = store.for_peer(&fingerprint()).unwrap();
        assert_eq!(to_peer.len(), 2, "peer view lists only peer deliveries");

        let isolated = ShareStore::new(other.path());
        assert!(
            isolated.for_document("doc-a").unwrap().is_empty(),
            "profiles do not share history"
        );

        // Injected failure: make the directory read-only so writing a temp file
        // fails — the existing history must stay intact.
        let before = fs::read(dir.path().join(FILE_NAME)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
            let err = store.record_email("doc-a", 1, 2).is_err();
            fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(err);
        }
        assert_eq!(
            fs::read(dir.path().join(FILE_NAME)).unwrap(),
            before,
            "failed write leaves the previous file byte-identical"
        );
        assert_eq!(store.for_document("doc-a").unwrap().len(), 3);

        // Purging one document removes exactly its records; other documents'
        // history and a repeat purge are untouched no-ops.
        store.purge_document("doc-a").unwrap();
        assert!(store.for_document("doc-a").unwrap().is_empty());
        assert_eq!(
            store.for_document("doc-b").unwrap().len(),
            1,
            "other documents keep their records"
        );
        store.purge_document("doc-a").unwrap();
        store.purge_document("never-shared").unwrap();
        assert_eq!(store.all().unwrap().len(), 1);
    }
}
