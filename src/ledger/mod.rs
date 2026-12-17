//! Integrity ledger (SYS-PAP-008, DET-PAP-011) and node identity
//! (SYS-PAP-007, DET-PAP-010).
//!
//! A blockchain-*type* mechanism (DD-004): a per-node, append-only chain of
//! signed, content-hashed entries — tamper evidence via the hash chain and
//! authorship via Ed25519 signatures — without distributed consensus or mining.
//! This keeps the local-first, no-central-infrastructure principles (PP-004/005)
//! while giving recipients a way to verify who created a document and that it
//! has not been altered since (SREQ-PAP-007).

pub mod identity;
pub mod proof;
mod segmented;

use crate::library_fs as fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use identity::NodeIdentity;

pub use papyrus_proof::{
    content_hash, verify_document, IdentityKeyAttestation, LedgerEntry, LedgerError,
    PeerIntroduction, ProofSuite, GENESIS_HASH, LEDGER_V2_PQ_CONTEXT, PROOF_ALG_ED25519_ML_DSA_65,
    PROOF_ALG_ED25519_SLH_DSA_SHA2_128S, PROOF_SCHEMA_V2,
};
use papyrus_proof::{hex_decode, hex_encode, verify_signature};

#[derive(Clone, Copy)]
pub enum DocumentVersionExpectation {
    Any,
    Unpublished,
    Version(u64),
}

/// Signed publication history with immutable records and authenticated lookup.
pub struct Ledger {
    path: PathBuf,
    append_lock: Arc<Mutex<()>>,
    migration_identity: Option<Arc<NodeIdentity>>,
}

impl Ledger {
    pub fn new(path: PathBuf) -> Self {
        static LOCKS: OnceLock<Mutex<std::collections::HashMap<PathBuf, Weak<Mutex<()>>>>> =
            OnceLock::new();
        let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let key = parent
            .canonicalize()
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().join(parent))
            .join(path.file_name().unwrap_or_default());
        let mut locks = LOCKS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let lock = locks.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let lock = Arc::new(Mutex::new(()));
            locks.insert(key, Arc::downgrade(&lock));
            lock
        });
        Ledger {
            path,
            append_lock: lock,
            migration_identity: None,
        }
    }

    /// Construct without touching history. Migration happens on the first requested
    /// ledger operation, through the same protected-library write admission.
    pub fn for_identity(path: PathBuf, identity: Arc<NodeIdentity>) -> Self {
        let mut ledger = Self::new(path);
        ledger.migration_identity = Some(identity);
        ledger
    }

    fn selected_head(&self) -> Result<Option<segmented::Head>, LedgerError> {
        // An unpublished profile has no history to convert. Reading it must
        // remain possible while the protected library is read-only.
        let head = self.segmented().head()?;
        if head.is_none() && !fs::exists(&self.path)? {
            return Ok(None);
        }
        if let Some(identity) = &self.migration_identity {
            // REQ-PAP-346: also finish interrupted format selection from an
            // intact authenticated indexed head, without reopening JSONL.
            self.prepare(identity)?;
            return self.segmented().head();
        }
        self.segmented().head()
    }

    pub fn read_all(&self) -> Result<Vec<LedgerEntry>, LedgerError> {
        if let Some(head) = self.selected_head()? {
            return self.segmented().all(&head);
        }
        self.read_legacy()
    }

    fn read_legacy(&self) -> Result<Vec<LedgerEntry>, LedgerError> {
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut entries = Vec::new();
        for (n, line) in raw.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let entry: LedgerEntry = serde_json::from_str(line)
                .map_err(|e| LedgerError::Corrupt(format!("line {}: {e}", n + 1)))?;
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Record a document version: build a signed entry chained to the tip and
    /// append it. Returns the new entry.
    pub fn record(
        &self,
        identity: &NodeIdentity,
        document_id: &str,
        doc_bytes: &[u8],
        timestamp: String,
    ) -> Result<LedgerEntry, LedgerError> {
        self.record_with_peer(identity, document_id, doc_bytes, timestamp, None)
    }

    /// Record a version with a signed P2P introduction (REQ-PAP-065).
    pub fn record_with_peer(
        &self,
        identity: &NodeIdentity,
        document_id: &str,
        doc_bytes: &[u8],
        timestamp: String,
        peer: Option<PeerIntroduction>,
    ) -> Result<LedgerEntry, LedgerError> {
        self.record_with_peer_after_version(
            identity,
            document_id,
            doc_bytes,
            timestamp,
            peer,
            DocumentVersionExpectation::Any,
        )
    }

    /// DET-PAP-178: append only when the caller's displayed document version
    /// is still the latest one. The check and append share one ledger mutex so
    /// simultaneous confirmations cannot both claim the same next version.
    pub fn record_with_peer_after_version(
        &self,
        identity: &NodeIdentity,
        document_id: &str,
        doc_bytes: &[u8],
        timestamp: String,
        peer: Option<PeerIntroduction>,
        expectation: DocumentVersionExpectation,
    ) -> Result<LedgerEntry, LedgerError> {
        self.record_with_peer_after_version_floor(
            identity,
            document_id,
            doc_bytes,
            timestamp,
            peer,
            expectation,
            None,
        )
    }

    /// REQ-PAP-393 / DET-PAP-393 (issue #1488): `floor` is the version a
    /// handed-over document's first own publication continues from. It applies
    /// only while this ledger holds no version of the document; expectations
    /// still compare this identity's own entries.
    #[allow(clippy::too_many_arguments)]
    pub fn record_with_peer_after_version_floor(
        &self,
        identity: &NodeIdentity,
        document_id: &str,
        doc_bytes: &[u8],
        timestamp: String,
        peer: Option<PeerIntroduction>,
        expectation: DocumentVersionExpectation,
        floor: Option<u64>,
    ) -> Result<LedgerEntry, LedgerError> {
        self.record_with_suite(
            identity,
            document_id,
            doc_bytes,
            timestamp,
            peer,
            expectation,
            floor,
            ProofSuite::HybridMlDsa65,
        )
    }

    /// Record a signed publication using an explicit hybrid post-quantum
    /// signature `suite` (`ed25519+ml-dsa-65` default or archival `ed25519+slh-dsa-sha2-128s`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_with_suite(
        &self,
        identity: &NodeIdentity,
        document_id: &str,
        doc_bytes: &[u8],
        timestamp: String,
        peer: Option<PeerIntroduction>,
        expectation: DocumentVersionExpectation,
        floor: Option<u64>,
        suite: ProofSuite,
    ) -> Result<LedgerEntry, LedgerError> {
        let _held = self
            .append_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let storage = self.segmented();
        let head = storage.ensure(identity, || self.read_legacy())?;
        let previous = storage.latest(&head, document_id)?;
        let (document_version, current) = match previous {
            Some(record) => (
                record
                    .document_version
                    .checked_add(1)
                    .ok_or_else(|| LedgerError::Corrupt("document version overflow".into()))?,
                Some(record.document_version),
            ),
            None => (floor.unwrap_or(0), None),
        };
        match expectation {
            DocumentVersionExpectation::Any => {}
            DocumentVersionExpectation::Unpublished if current.is_some() => {
                return Err(LedgerError::DocumentVersionMismatch { current });
            }
            DocumentVersionExpectation::Version(expected) if current != Some(expected) => {
                return Err(LedgerError::DocumentVersionMismatch { current });
            }
            _ => {}
        }
        let index = head.count;
        let prev_hash = head.tip.clone();
        let author = hex_encode(identity.public_key().as_bytes());
        let pq_author = match suite {
            ProofSuite::HybridMlDsa65 => identity.ml_dsa_65_public_key_hex(),
            ProofSuite::HybridSlhDsaSha2_128s => identity.slh_dsa_sha2_128s_public_key_hex(),
        };
        let mut entry = LedgerEntry {
            index,
            document_version: Some(document_version),
            document_id: document_id.to_string(),
            prev_hash,
            content_hash: content_hash(doc_bytes),
            author,
            timestamp,
            peer,
            signature: String::new(),
            schema: Some(PROOF_SCHEMA_V2),
            alg: Some(suite.as_alg().to_string()),
            pq_author: Some(pq_author),
            pq_signature: None,
        };
        let payload = entry.signing_payload();
        let signature = identity.sign(&payload);
        entry.signature = hex_encode(&signature.to_bytes());
        let (_pq_pk, pq_sig_hex) = identity
            .sign_pq(suite, &payload, LEDGER_V2_PQ_CONTEXT)
            .map_err(|e| LedgerError::Corrupt(e.to_string()))?;
        entry.pq_signature = Some(pq_sig_hex);

        storage.append(identity, &head, &entry, document_version)?;
        Ok(entry)
    }

    fn segmented(&self) -> segmented::Storage {
        segmented::Storage::new(self.path.with_extension("jsonl.d"))
    }

    /// REQ-PAP-346: one-time legacy conversion, preserving the original proof bytes.
    pub fn prepare(&self, identity: &NodeIdentity) -> Result<(), LedgerError> {
        let _held = self
            .append_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.segmented()
            .ensure(identity, || self.read_legacy())
            .map(|_| ())
    }

    /// The selected signed head attests the chain verified at migration and
    /// extended only by linked, signed entries. A full audit remains explicit.
    pub fn verify_selected(&self) -> Result<(), LedgerError> {
        let storage = self.segmented();
        if let Some(head) = self.selected_head()? {
            if head.count > 0 {
                let tip = storage.ordinal(&head, head.count - 1)?;
                if tip.entry.entry_hash() != head.tip {
                    return Err(LedgerError::BrokenChain {
                        index: head.count - 1,
                    });
                }
            }
            return Ok(());
        }
        verify_chain(&self.read_legacy()?)
    }

    /// One explicitly selected publication, without reading unrelated history.
    pub fn entry_at(&self, index: u64) -> Result<Option<LedgerEntry>, LedgerError> {
        if let Some(head) = self.selected_head()? {
            if index >= head.count {
                return Ok(None);
            }
            return self
                .segmented()
                .ordinal(&head, index)
                .map(|record| Some(record.entry));
        }
        Ok(self
            .read_legacy()?
            .into_iter()
            .find(|entry| entry.index == index))
    }

    /// The most recent entry recorded for a given document id.
    pub fn latest_for(&self, document_id: &str) -> Result<Option<LedgerEntry>, LedgerError> {
        let storage = self.segmented();
        if let Some(head) = self.selected_head()? {
            return Ok(storage
                .latest(&head, document_id)?
                .map(|record| record.entry));
        }
        Ok(self
            .read_legacy()?
            .into_iter()
            .rfind(|entry| entry.document_id == document_id))
    }

    /// REQ-PAP-346 / DET-PAP-341: authenticate one publication against one
    /// signed-head snapshot. This is not a fresh audit of unrelated objects.
    pub fn verified_latest_for(
        &self,
        document_id: &str,
    ) -> Result<Option<(LedgerEntry, u64)>, LedgerError> {
        if let Some(head) = self.selected_head()? {
            return self
                .segmented()
                .verified_latest(&head, document_id)
                .map(|record| record.map(|record| (record.entry, record.document_version)));
        }
        // Explicit unbound legacy tooling retains full legacy validation. App
        // identity runtimes convert once in selected_head before reaching here.
        let entries = self.read_legacy()?;
        verify_chain(&entries)?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.document_id == document_id)
            .enumerate()
            .last()
            .map(|(version, entry)| (entry, version as u64)))
    }

    /// REQ-PAP-467 / DET-PAP-491: authenticated ascending publications of one document.
    pub fn versions_for(&self, document_id: &str) -> Result<Vec<(LedgerEntry, u64)>, LedgerError> {
        if let Some(head) = self.selected_head()? {
            return Ok(self
                .segmented()
                .versions_for(&head, document_id)?
                .into_iter()
                .map(|record| (record.entry, record.document_version))
                .collect());
        }
        let entries = self.read_legacy()?;
        verify_chain(&entries)?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.document_id == document_id)
            .enumerate()
            .map(|(ordinal, entry)| {
                let version = entry.document_version.unwrap_or(ordinal as u64);
                (entry, version)
            })
            .collect())
    }

    /// REQ-PAP-467 / DET-PAP-491: authenticated single historical version lookup.
    pub fn entry_for_version(
        &self,
        document_id: &str,
        version: u64,
    ) -> Result<Option<(LedgerEntry, u64)>, LedgerError> {
        if let Some(head) = self.selected_head()? {
            return self
                .segmented()
                .version(&head, document_id, version)
                .map(|record| record.map(|record| (record.entry, record.document_version)));
        }
        let entries = self.read_legacy()?;
        verify_chain(&entries)?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.document_id == document_id)
            .enumerate()
            .find_map(|(ordinal, entry)| {
                let resolved = entry.document_version.unwrap_or(ordinal as u64);
                (resolved == version).then_some((entry, resolved))
            }))
    }

    /// Resolve the document-local version of an entry. New entries carry the
    /// authenticated value; an author's legacy ledger can recover the same
    /// ordinal from its complete chain without rewriting signed history.
    pub fn version_for_entry(&self, entry: &LedgerEntry) -> Result<u64, LedgerError> {
        if let Some(version) = entry.document_version {
            return Ok(version);
        }
        let storage = self.segmented();
        if let Some(head) = self.selected_head()? {
            let record = storage.ordinal(&head, entry.index)?;
            if record.entry != *entry {
                return Err(LedgerError::NotRecorded);
            }
            return Ok(record.document_version);
        }
        let matching = self
            .read_legacy()?
            .into_iter()
            .filter(|candidate| candidate.document_id == entry.document_id);
        for (version, candidate) in (0_u64..).zip(matching) {
            if candidate.index == entry.index {
                return Ok(version);
            }
        }
        Err(LedgerError::NotRecorded)
    }
}

/// Verify the whole chain: each entry's signature is valid and each `prev_hash`
/// matches the actual hash of the preceding entry (DET-PAP-011).
pub fn verify_chain(entries: &[LedgerEntry]) -> Result<(), LedgerError> {
    let mut prev = GENESIS_HASH.to_string();
    for entry in entries {
        if entry.prev_hash != prev {
            return Err(LedgerError::BrokenChain { index: entry.index });
        }
        verify_signature(entry)?;
        prev = entry.entry_hash();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn setup() -> (TempDir, Ledger, NodeIdentity) {
        let dir = TempDir::new().unwrap();
        let ledger = Ledger::new(dir.path().join("ledger.jsonl"));
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        (dir, ledger, identity)
    }

    // CONFORMANCE: REQ-PAP-393 / UT-PAP-935
    // COUNTEREXAMPLE: a handed-over document's first own version restarts at 0, the floor overrides an own entry, or an Unpublished expectation fails on the first own publication.
    #[test]
    fn ut_pap_935_version_floor_continues_a_handed_over_line() {
        let (_dir, ledger, id) = setup();
        let record = |bytes: &[u8], expectation, floor| {
            ledger.record_with_peer_after_version_floor(
                &id,
                "doc-moved",
                bytes,
                "2026-11-12T10:00:00Z".into(),
                None,
                expectation,
                floor,
            )
        };
        let first = record(b"v5", DocumentVersionExpectation::Unpublished, Some(5)).unwrap();
        assert_eq!(first.document_version, Some(5));
        let second = record(b"v6", DocumentVersionExpectation::Version(5), Some(5)).unwrap();
        assert_eq!(second.document_version, Some(6));
        let third = record(b"v7", DocumentVersionExpectation::Any, Some(1)).unwrap();
        assert_eq!(
            third.document_version,
            Some(7),
            "an own entry outranks the floor"
        );
        let plain = ledger
            .record_with_peer_after_version(
                &id,
                "doc-plain",
                b"x",
                "2026-11-12T10:00:00Z".into(),
                None,
                DocumentVersionExpectation::Any,
            )
            .unwrap();
        assert_eq!(plain.document_version, Some(0));
        verify_document(b"v5", &first).unwrap();
        assert_eq!(
            ledger
                .latest_for("doc-moved")
                .unwrap()
                .unwrap()
                .document_version,
            Some(7)
        );
    }

    /// UT-PAP-022 (traces to DET-PAP-011)
    #[test]
    fn ut_pap_022_record_and_verify() {
        let (_dir, ledger, id) = setup();
        let doc = b"<h1>Contract</h1><p>Terms.</p>";

        let entry = ledger
            .record(&id, "contract", doc, "2026-07-02T10:00:00Z".into())
            .expect("record");
        assert_eq!(entry.index, 0);
        assert_eq!(entry.document_version, Some(0));
        assert_eq!(entry.prev_hash, GENESIS_HASH);
        assert_eq!(entry.author, id.fingerprint());

        // A recorded document verifies (authorship + integrity).
        assert!(
            verify_document(doc, &entry).is_ok(),
            "recorded doc verifies"
        );

        // One flipped byte → ContentMismatch.
        let tampered = b"<h1>Contract</h1><p>Terms!</p>";
        assert!(
            matches!(
                verify_document(tampered, &entry),
                Err(LedgerError::ContentMismatch)
            ),
            "altered document must not verify"
        );

        // A second version chains onto the first.
        let doc2 = b"<h1>Contract</h1><p>Revised terms.</p>";
        let entry2 = ledger
            .record(&id, "contract", doc2, "2026-07-02T11:00:00Z".into())
            .expect("record 2");
        assert_eq!(entry2.index, 1);
        assert_eq!(entry2.document_version, Some(1));
        assert_eq!(
            entry2.prev_hash,
            entry.entry_hash(),
            "chains to previous entry"
        );

        // Whole-chain verification passes.
        let entries = ledger.read_all().unwrap();
        assert_eq!(entries.len(), 2);
        assert!(verify_chain(&entries).is_ok(), "intact chain verifies");

        // latest_for returns the most recent version.
        let latest = ledger.latest_for("contract").unwrap().unwrap();
        assert_eq!(latest.index, 1);
    }

    #[test]
    fn ut_pap_628_publication_does_not_rewrite_monolithic_ledger() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: publishing one document replaces an ever-growing
        // JSONL object, forcing all old history through protected publication.
        let (directory, ledger, identity) = setup();
        let mut expected = Vec::new();
        for index in 0..8 {
            expected.push(
                ledger
                    .record(
                        &identity,
                        &format!("document-{index}"),
                        b"body",
                        "2026-09-20T00:00:00Z".into(),
                    )
                    .unwrap(),
            );
        }
        assert!(
            !ledger.path.exists(),
            "new publications must not create a monolithic ledger payload"
        );
        let reopened = Ledger::new(directory.path().join("ledger.jsonl"));
        assert_eq!(reopened.read_all().unwrap(), expected);
        assert_eq!(
            reopened.latest_for("document-7").unwrap(),
            expected.last().cloned()
        );
        assert!(verify_chain(&expected).is_ok());
    }

    /// UT-PAP-023 (traces to DET-PAP-011)
    #[test]
    fn ut_pap_023_tamper_detection() {
        let (_dir, ledger, id) = setup();
        ledger
            .record(&id, "a", b"one", "2026-07-02T10:00:00Z".into())
            .unwrap();
        ledger
            .record(&id, "a", b"two", "2026-07-02T10:05:00Z".into())
            .unwrap();
        let mut entries = ledger.read_all().unwrap();

        // Forge the signature on entry 0 → BadSignature at 0.
        let mut forged = entries.clone();
        forged[0].signature = "00".repeat(64);
        assert!(
            matches!(
                verify_chain(&forged),
                Err(LedgerError::BadSignature { index: 0 })
            ),
            "forged signature detected"
        );

        // Alter recorded content of entry 1 without re-chaining → BrokenChain at 1
        // (its prev_hash no longer matches entry 0, which is unchanged) OR a bad
        // signature; either way it must fail. Here we break the chain link.
        entries[1].prev_hash = "11".repeat(32);
        assert!(
            matches!(
                verify_chain(&entries),
                Err(LedgerError::BrokenChain { index: 1 })
            ),
            "broken chain link detected at the right index"
        );
    }

    /// UT-PAP-046 (traces to DET-PAP-039)
    #[test]
    fn ut_pap_046_peer_introduction_is_signed_without_breaking_legacy_payload() {
        let (_dir, ledger, id) = setup();
        let legacy = ledger
            .record(&id, "legacy", b"one", "2026-07-12T10:00:00Z".into())
            .unwrap();
        assert!(legacy.peer.is_none());
        let baseline_lines = legacy
            .signing_payload()
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        assert_eq!(baseline_lines, 9);
        assert!(verify_document(b"one", &legacy).is_ok());

        let intro = PeerIntroduction {
            version: 1,
            protocol: "papyrus/artifact/1".into(),
            endpoint: id.fingerprint(),
        };
        let introduced = ledger
            .record_with_peer(
                &id,
                "introduced",
                b"two",
                "2026-07-12T10:01:00Z".into(),
                Some(intro.clone()),
            )
            .unwrap();
        assert_eq!(
            introduced
                .signing_payload()
                .iter()
                .filter(|b| **b == b'\n')
                .count(),
            baseline_lines + 1
        );
        assert_eq!(introduced.peer, Some(intro));
        assert!(verify_document(b"two", &introduced).is_ok());

        let mut altered = introduced.clone();
        altered.peer.as_mut().unwrap().protocol = "attacker/1".into();
        assert!(matches!(
            verify_document(b"two", &altered),
            Err(LedgerError::BadSignature { .. })
        ));
        let json = serde_json::to_string(&introduced).unwrap();
        assert_eq!(
            serde_json::from_str::<LedgerEntry>(&json).unwrap(),
            introduced
        );
    }

    /// UT-PAP-073 (traces to DET-PAP-011)
    #[test]
    fn ut_pap_073_document_versions_are_independent_and_legacy_payloads_verify() {
        let (_dir, ledger, id) = setup();
        let mut recorded = Vec::new();
        for (document, body) in [
            ("a", b"a0"),
            ("a", b"a1"),
            ("b", b"b0"),
            ("a", b"a2"),
            ("c", b"c0"),
        ] {
            recorded.push(
                ledger
                    .record(&id, document, body, "2026-07-19T10:00:00Z".into())
                    .unwrap(),
            );
        }
        assert_eq!(
            recorded.iter().map(|entry| entry.index).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(
            recorded
                .iter()
                .map(LedgerEntry::display_version)
                .collect::<Vec<_>>(),
            vec![0, 1, 0, 2, 0]
        );
        assert!(verify_chain(&ledger.read_all().unwrap()).is_ok());

        let mut altered = recorded[4].clone();
        altered.document_version = Some(7);
        assert!(matches!(
            verify_document(b"c0", &altered),
            Err(LedgerError::BadSignature { .. })
        ));

        let legacy_ledger = Ledger::new(_dir.path().join("legacy.jsonl"));
        let mut legacy_entries = Vec::new();
        for (index, document_id, body) in [
            (0, "legacy-a", b"a0"),
            (1, "legacy-b", b"b0"),
            (2, "legacy-a", b"a1"),
        ] {
            let mut legacy = LedgerEntry {
                index,
                document_version: None,
                document_id: document_id.into(),
                prev_hash: legacy_entries
                    .last()
                    .map(LedgerEntry::entry_hash)
                    .unwrap_or_else(|| GENESIS_HASH.into()),
                content_hash: content_hash(body),
                author: id.fingerprint(),
                timestamp: "2026-07-19T10:01:00Z".into(),
                peer: None,
                signature: String::new(),
                schema: None,
                alg: None,
                pq_author: None,
                pq_signature: None,
            };
            legacy.signature = hex_encode(&id.sign(&legacy.signing_payload()).to_bytes());
            legacy_entries.push(legacy);
        }
        let jsonl = legacy_entries
            .iter()
            .map(|entry| serde_json::to_string(entry).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        assert!(!jsonl.contains("document_version"));
        fs::write(&legacy_ledger.path, jsonl).unwrap();
        let reloaded = legacy_ledger.read_all().unwrap();
        assert!(verify_chain(&reloaded).is_ok());
        assert_eq!(legacy_ledger.version_for_entry(&reloaded[1]).unwrap(), 0);
        assert_eq!(legacy_ledger.version_for_entry(&reloaded[2]).unwrap(), 1);
        assert_eq!(reloaded[2].display_version(), 2);
    }

    // CONFORMANCE: REQ-PAP-054 / UT-PAP-1217
    // COUNTEREXAMPLE: a mixed v1 -> v2 hash chain fails verification, or tampering with the v2 pq_signature goes undetected in verify_chain.
    #[test]
    fn ut_pap_1217_mixed_v1_v2_ledger_chain_and_pq_tamper() {
        let (dir, ledger, id) = setup();
        let mut v1 = LedgerEntry {
            index: 0,
            document_version: Some(0),
            document_id: "doc-mixed".into(),
            prev_hash: GENESIS_HASH.into(),
            content_hash: content_hash(b"v1-body"),
            author: id.fingerprint(),
            timestamp: "2026-12-09T10:00:00Z".into(),
            peer: None,
            signature: String::new(),
            schema: None,
            alg: None,
            pq_author: None,
            pq_signature: None,
        };
        v1.signature = hex_encode(&id.sign(&v1.signing_payload()).to_bytes());
        fs::write(&ledger.path, serde_json::to_string(&v1).unwrap() + "\n").unwrap();

        let v2 = ledger
            .record(&id, "doc-mixed", b"v2-body", "2026-12-10T10:00:00Z".into())
            .unwrap();
        assert_eq!(v2.proof_schema(), 2);
        assert_eq!(v2.proof_algorithm(), PROOF_ALG_ED25519_ML_DSA_65);
        assert_eq!(v2.prev_hash, v1.entry_hash());

        let reopened = Ledger::new(dir.path().join("ledger.jsonl"));
        let all = reopened.read_all().unwrap();
        assert_eq!(all.len(), 2);
        assert!(verify_chain(&all).is_ok());

        let mut forged = all.clone();
        let mut pq_sig = forged[1].pq_signature.clone().unwrap();
        let ch = pq_sig.remove(0);
        pq_sig.insert(0, if ch == '0' { '1' } else { '0' });
        forged[1].pq_signature = Some(pq_sig);
        assert!(matches!(
            verify_chain(&forged),
            Err(LedgerError::BadSignature { index: 1 })
        ));
    }

    // CONFORMANCE: REQ-PAP-467 / UT-PAP-1247
    // COUNTEREXAMPLE: versions_for returns another document's entries, drops earlier versions on pre-upgrade segmented ledgers, returns unsorted versions, or breaks when version_floor > 0.
    #[test]
    fn ut_pap_1247_versions_for_and_entry_for_version() {
        let (_dir, ledger, id) = setup();
        let a0 = ledger
            .record(&id, "doc-a", b"a0", "2026-12-10T10:00:00Z".into())
            .unwrap();
        let _b0 = ledger
            .record(&id, "doc-b", b"b0", "2026-12-10T10:01:00Z".into())
            .unwrap();
        let a1 = ledger
            .record(&id, "doc-a", b"a1", "2026-12-10T10:02:00Z".into())
            .unwrap();
        let h5 = ledger
            .record_with_peer_after_version_floor(
                &id,
                "doc-handover",
                b"h5",
                "2026-12-10T10:03:00Z".into(),
                None,
                DocumentVersionExpectation::Unpublished,
                Some(5),
            )
            .unwrap();
        let a2 = ledger
            .record(&id, "doc-a", b"a2", "2026-12-10T10:04:00Z".into())
            .unwrap();

        let versions = ledger.versions_for("doc-a").unwrap();
        assert_eq!(versions, vec![(a0, 0), (a1.clone(), 1), (a2, 2)]);
        assert_eq!(ledger.entry_for_version("doc-a", 1).unwrap(), Some((a1, 1)));
        assert_eq!(ledger.entry_for_version("doc-a", 9).unwrap(), None);
        assert_eq!(
            ledger.versions_for("doc-handover").unwrap(),
            vec![(h5.clone(), 5)]
        );
        assert_eq!(
            ledger.entry_for_version("doc-handover", 5).unwrap(),
            Some((h5, 5))
        );

        let all = ledger.read_all().unwrap();
        segmented::tests::verify_pre_upgrade_versions_for_fallback(&id, &all, "doc-a", &versions);
    }
}
