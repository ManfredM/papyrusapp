//! Received artifact and grouped-inbox contracts.

use crate::library_fs as fs;
use std::collections::BTreeMap;

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::ledger::proof::{self, Verdict};
use crate::p2p::{
    artifact_title, read_json_or_default, validate_inbox_name, validate_introduction, verdict_name,
    write_bytes_atomic, write_json_atomic, PeerStore,
};

use super::protocol::{P2pError, MAX_ARTIFACT_BYTES};

/// Maximum pending unimported artifacts retained in the Inbox queue (issue #1856).
pub(crate) const MAX_INBOX_ARTIFACTS: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceivedArtifact {
    pub name: String,
    pub document_id: String,
    pub author: String,
    pub index: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default)]
    pub title: String,
    pub timestamp: String,
    pub received_at: String,
    pub bytes: usize,
    /// REQ-PAP-394 (issue #1488): the identity that created the document
    /// line, when a later maintainer signed this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// DET-PAP-111: one received version within a document group. Every version
/// keeps its own content-addressed `name`, so open/import by name is unchanged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceivedVersion {
    pub name: String,
    pub version: u64,
    pub bytes: usize,
    pub timestamp: String,
    pub received_at: String,
}

/// DET-PAP-111 / REQ-PAP-138: the received versions of one document, keyed by
/// signing author and document id, latest first (`latest == versions[0]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceivedGroup {
    /// The signer of the latest version (its current maintainer).
    pub author: String,
    /// REQ-PAP-394: the identity that created the document line.
    pub line: String,
    pub document_id: String,
    pub title: String,
    pub latest: ReceivedVersion,
    pub versions: Vec<ReceivedVersion>,
}

impl PeerStore {
    pub fn list_inbox(&self) -> Result<Vec<ReceivedArtifact>, P2pError> {
        let mut index = read_json_or_default::<Vec<ReceivedArtifact>>(&self.inbox_index_path())?;
        for item in &mut index {
            if item.title.trim().is_empty() || item.version.is_none() {
                let bytes = self.read_inbox(&item.name)?;
                if item.title.trim().is_empty() {
                    item.title = artifact_title(&bytes);
                }
                if item.version.is_none() {
                    item.version = crate::ledger::proof::verify_presented(&bytes)
                        .entry
                        .map(|entry| entry.display_version())
                        .or(Some(item.index));
                }
            }
        }
        Ok(index)
    }

    /// REQ-PAP-138 / DET-PAP-111: present the inbox grouped by `(author,
    /// document id)`, latest version forward, older versions retained and still
    /// retrievable. This is a read over `list_inbox()` — it writes nothing and
    /// drops no version — so the sender-side "latest, older marked stale"
    /// collapse now has its receive-side mirror.
    pub fn list_inbox_grouped(&self) -> Result<Vec<ReceivedGroup>, P2pError> {
        let index = self.list_inbox()?;
        // Bucket by (author, document id). `list_inbox` returns rows in receipt
        // order, so first-encounter order is oldest-first; the final sort makes
        // group order newest-first to match the flat list's reversed display.
        let mut order: Vec<(String, String)> = Vec::new();
        let mut buckets: BTreeMap<(String, String), Vec<ReceivedArtifact>> = BTreeMap::new();
        for item in index {
            // REQ-PAP-394: versions from a later maintainer join their line.
            let line = item.line.clone().unwrap_or_else(|| item.author.clone());
            let key = (line, item.document_id.clone());
            if !buckets.contains_key(&key) {
                order.push(key.clone());
            }
            buckets.entry(key).or_default().push(item);
        }
        let mut groups = Vec::with_capacity(order.len());
        for key in &order {
            let mut items = buckets.remove(key).expect("bucket exists for ordered key");
            // Latest first: highest display version, then highest signed index
            // (a later publication from the same signer), then most recent
            // receipt — deterministic even when one author re-sends the same
            // display version as different bytes (two hashes).
            items.sort_by(|a, b| {
                let av = a.version.unwrap_or(a.index);
                let bv = b.version.unwrap_or(b.index);
                bv.cmp(&av)
                    .then_with(|| b.index.cmp(&a.index))
                    .then_with(|| crate::store::rfc3339_cmp(&b.received_at, &a.received_at))
            });
            let versions: Vec<ReceivedVersion> = items
                .iter()
                .map(|item| ReceivedVersion {
                    name: item.name.clone(),
                    version: item.version.unwrap_or(item.index),
                    bytes: item.bytes,
                    timestamp: item.timestamp.clone(),
                    received_at: item.received_at.clone(),
                })
                .collect();
            let latest = versions[0].clone();
            let title = items[0].title.clone();
            let author = items[0].author.clone();
            let (line, document_id) = key.clone();
            groups.push(ReceivedGroup {
                author,
                line,
                document_id,
                title,
                latest,
                versions,
            });
        }
        // Newest latest-version receipt first, chronologically; document id
        // breaks an exact tie so the order is fully deterministic.
        groups.sort_by(|a, b| {
            crate::store::rfc3339_cmp(&b.latest.received_at, &a.latest.received_at)
                .then_with(|| a.document_id.cmp(&b.document_id))
        });
        Ok(groups)
    }

    pub fn read_inbox(&self, name: &str) -> Result<Vec<u8>, P2pError> {
        validate_inbox_name(name)?;
        Ok(fs::read(self.root.join("inbox").join(name))?)
    }

    /// DET-PAP-047: Inbox is a pending transport queue. Consume exactly one
    /// opaque item only after its immutable library import has succeeded.
    pub fn remove_inbox(&self, name: &str) -> Result<(), P2pError> {
        validate_inbox_name(name)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("inbox lock poisoned".into()))?;
        let mut index = read_json_or_default::<Vec<ReceivedArtifact>>(&self.inbox_index_path())?;
        let previous_len = index.len();
        index.retain(|item| item.name != name);
        if index.len() != previous_len {
            write_json_atomic(&self.inbox_index_path(), &index)?;
        }
        // The index is authoritative. A failed/unnecessary unlink can leave
        // only an unreachable content-addressed orphan, never a visible item.
        let _ = fs::remove_file(self.root.join("inbox").join(name));
        Ok(())
    }

    pub(crate) fn accept_received(
        &self,
        artifact: &[u8],
        remote: &EndpointId,
    ) -> Result<ReceivedArtifact, P2pError> {
        if artifact.len() > MAX_ARTIFACT_BYTES {
            return Err(P2pError::Invalid(
                "artifact exceeds the 64 MiB limit".into(),
            ));
        }
        let presented = proof::verify_presented(artifact);
        if presented.verdict != Verdict::Verified {
            return Err(P2pError::Invalid(format!(
                "received artifact is {}",
                verdict_name(presented.verdict)
            )));
        }
        let entry = presented.entry.expect("verified proof has an entry");
        let intro = validate_introduction(&entry.author, entry.peer.as_ref())?;
        // REQ-PAP-347 / DET-PAP-342: admission authenticates the forwarder;
        // the independent proof retains the original author. Neither is a new contact.
        if self.is_blocked_checked(&entry.author)? {
            return Err(P2pError::Invalid(crate::p2p::BLOCKED_MSG.into()));
        }
        crate::portable_references::parse(
            std::str::from_utf8(artifact).map_err(|e| P2pError::Invalid(e.to_string()))?,
        )
        .map_err(|e| P2pError::Invalid(e.to_string()))?;

        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("inbox lock poisoned".into()))?;
        let inbox = self.root.join("inbox");
        let name = format!("{}.html", entry.content_hash);
        let mut index = read_json_or_default::<Vec<ReceivedArtifact>>(&self.inbox_index_path())?;
        let already_indexed = index.iter().any(|item| item.name == name);
        if !already_indexed && index.len() >= MAX_INBOX_ARTIFACTS {
            return Err(P2pError::Invalid("inbox queue is full".into()));
        }
        let path = inbox.join(&name);
        if path.exists() {
            if fs::read(&path)? != artifact {
                return Err(P2pError::Invalid("inbox hash collision".into()));
            }
        } else {
            write_bytes_atomic(&path, artifact)?;
        }
        let version = entry.display_version();
        let received_document_id = entry.document_id.clone();
        let received = ReceivedArtifact {
            name: name.clone(),
            document_id: entry.document_id,
            author: entry.author.clone(),
            index: entry.index,
            version: Some(version),
            title: artifact_title(artifact),
            timestamp: entry.timestamp,
            received_at: crate::store::now_rfc3339(),
            bytes: artifact.len(),
            line: std::str::from_utf8(artifact).ok().and_then(|text| {
                crate::handover::artifact_line(text, &received_document_id, &entry.author)
            }),
        };
        if !already_indexed {
            index.push(received.clone());
            write_json_atomic(&self.inbox_index_path(), &index)?;
        }
        drop(_guard);
        // REQ-PAP-144: receipt never creates or widens a relationship. This
        // used to `upsert` the sender — the line that turned an unsolicited
        // delivery into a standing contact. An already-saved peer has only its
        // `last_seen` refreshed; an unsaved one is not added.
        let _ = intro;
        self.touch_last_seen(&remote.to_string())?;
        Ok(received)
    }
}
