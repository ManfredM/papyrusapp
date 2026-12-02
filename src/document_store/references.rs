//! REQ-PAP-348/349 / DET-PAP-342: disposable provenance-keyed receiver index.
use super::repository::DocumentStore;
use crate::library_fs as fs;
use crate::portable_references::{self as portable, Manifest, Reference};
use crate::store::{DocumentMeta, StoreError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    candidates: BTreeSet<String>,
    owners: BTreeSet<String>,
}
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub meta: DocumentMeta,
    pub entry: crate::ledger::LedgerEntry,
    pub semantic_hash: String,
    /// REQ-PAP-394: the author whose document line this version continues.
    pub line: String,
}
#[derive(Debug)]
pub(crate) struct Resolution {
    pub local_id: Option<String>,
    pub document_available: bool,
    pub exact_version_available: Option<bool>,
    pub resolution: &'static str,
    pub freshness: &'static str,
}
impl DocumentStore {
    fn reference_index_root(&self) -> PathBuf {
        self.root.join(".portable-references-v1")
    }
    fn reference_record(&self, key: &str) -> PathBuf {
        self.reference_index_root().join(format!("{key}.json"))
    }
    fn read_reference_record(&self, key: &str) -> Result<Record, StoreError> {
        match fs::read(self.reference_record(key)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(portable::corrupt),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Record::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn update_reference_record(
        &self,
        key: &str,
        id: &str,
        candidate: bool,
    ) -> Result<(), StoreError> {
        let mut record = self.read_reference_record(key)?;
        let changed = if candidate {
            record.candidates.insert(id.into())
        } else {
            record.owners.insert(id.into())
        };
        if changed {
            self.write_atomic(
                &self.reference_record(key),
                &serde_json::to_string(&record).map_err(portable::corrupt)?,
            )?;
        }
        Ok(())
    }
    /// Proof, stable identity and stored pedigree must agree. Derivatives never qualify.
    pub(crate) fn reference_candidate(&self, id: &str) -> Result<Option<Candidate>, StoreError> {
        let meta = match self.read_meta(id) {
            Ok(meta) => meta,
            Err(StoreError::NotFound) => return Ok(None),
            Err(error) => return Err(error),
        };
        if !meta.immutable || meta.archived {
            return Ok(None);
        }
        let html = match fs::read_to_string(self.received_path(id)) {
            Ok(html) => html,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let proof = crate::ledger::proof::verify_presented(html.as_bytes());
        if proof.verdict != crate::ledger::proof::Verdict::Verified {
            return Ok(None);
        }
        let entry = proof.entry.expect("verified entry");
        let Some(pedigree) = &meta.pedigree else {
            return Ok(None);
        };
        if pedigree.relation != "received"
            || pedigree.root.node != entry.author
            || pedigree.root.document_id != entry.document_id
            || pedigree.root.content_hash != entry.content_hash
            || meta.node != entry.author
        {
            return Ok(None);
        }
        let canonical = crate::ledger::proof::strip(&html)
            .map_err(portable::corrupt)?
            .expect("verified block")
            .0;
        let authored = crate::share::authored_html(&portable::strip(&canonical)?);
        let body = super::render::extract_body(&authored)?;
        // The original standalone design is signed; the receiver's default design is unrelated.
        let marker = "data-papyrus-design=\"";
        let design = authored
            .split_once(marker)
            .and_then(|(_, s)| s.split_once('"'))
            .map(|(d, _)| d)
            .unwrap_or("");
        let mut original = meta.clone();
        original.design = design.into();
        let semantic_hash =
            crate::local_sources::reference_graph::reference_content_hash(&original, body);
        let line = pedigree.root.line_author().to_string();
        Ok(Some(Candidate {
            meta,
            entry,
            semantic_hash,
            line,
        }))
    }
    pub(crate) fn received_references(&self, id: &str) -> Result<Option<Manifest>, StoreError> {
        let meta = self.read_meta(id)?;
        if !meta.immutable {
            return Ok(None);
        }
        let html = fs::read_to_string(self.received_path(id))?;
        if crate::ledger::proof::verify_presented(html.as_bytes()).verdict
            != crate::ledger::proof::Verdict::Verified
        {
            return Err(portable::corrupt("source proof is invalid"));
        }
        portable::parse(&html)
    }
    fn register_references_unlocked(&self, id: &str) -> Result<(), StoreError> {
        // Archived sources remain indexed so restoring them requires no content rewrite.
        let meta = self.read_meta(id)?;
        if !meta.immutable {
            return Ok(());
        }
        let html = fs::read_to_string(self.received_path(id))?;
        let proof = crate::ledger::proof::verify_presented(html.as_bytes());
        if proof.verdict != crate::ledger::proof::Verdict::Verified {
            return Err(portable::corrupt("invalid indexed artifact"));
        }
        let entry = proof.entry.expect("verified entry");
        let refs = portable::parse(&html)?;
        // REQ-PAP-394: index a later maintainer's version under its line.
        let line = meta
            .pedigree
            .as_ref()
            .map(|pedigree| pedigree.root.line_author().to_string())
            .unwrap_or_else(|| entry.author.clone());
        self.update_reference_record(&portable::identity_key(&line, &entry.document_id), id, true)?;
        if let Some(manifest) = refs {
            for r in manifest.references {
                self.update_reference_record(&r.key(), id, false)?;
            }
        }
        Ok(())
    }
    fn ensure_reference_index_unlocked(&self) -> Result<(), StoreError> {
        let root = self.reference_index_root();
        if root.join("ready").exists() {
            return Ok(());
        }
        fs::create_dir_all(&root)?;
        // This is recovery only, never normal target arrival or graph traversal.
        for meta in self.list()? {
            if meta.immutable && self.received_path(&meta.id).exists() {
                self.register_references_unlocked(&meta.id)?;
            }
        }
        self.write_atomic(&root.join("ready"), "1")?;
        Ok(())
    }
    pub(crate) fn existing_receipt(
        &self,
        root: &crate::store::PedigreeRoot,
    ) -> Result<Option<DocumentMeta>, StoreError> {
        let _guard = self
            .reference_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_reference_index_unlocked()?;
        let record =
            self.read_reference_record(&portable::identity_key(&root.node, &root.document_id))?;
        for id in record.candidates {
            match self.read_meta(&id) {
                Ok(meta)
                    if meta.immutable
                        && meta.pedigree.as_ref().is_some_and(|p| {
                            p.root.node == root.node
                                && p.root.document_id == root.document_id
                                && p.root.content_hash == root.content_hash
                        }) =>
                {
                    return Ok(Some(meta))
                }
                Ok(_) | Err(StoreError::NotFound) => (),
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
    pub(crate) fn register_received_references(&self, id: &str) -> Result<(), StoreError> {
        let _guard = self
            .reference_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_reference_index_unlocked()?;
        self.register_references_unlocked(id)
    }
    pub(crate) fn received_by_identity(
        &self,
        author: &str,
        id: &str,
    ) -> Result<Vec<Candidate>, StoreError> {
        let _guard = self
            .reference_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_reference_index_unlocked()?;
        let record = self.read_reference_record(&portable::identity_key(author, id))?;
        let mut candidates = Vec::new();
        for local in record.candidates {
            if let Some(c) = self.reference_candidate(&local)? {
                if c.line == author && c.entry.document_id == id {
                    candidates.push(c);
                }
            }
        }
        Ok(candidates)
    }
    pub(crate) fn portable_incoming(&self, id: &str) -> Result<BTreeSet<String>, StoreError> {
        // No new portable imports means no portable incoming edges.
        if !self.reference_index_root().exists() {
            return Ok(BTreeSet::new());
        }
        let meta = self.read_meta(id)?;
        if meta.archived {
            return Ok(BTreeSet::new());
        }
        let (author, document_id) = if meta.immutable {
            let Some(candidate) = self.reference_candidate(id)? else {
                return Ok(BTreeSet::new());
            };
            (candidate.line, candidate.entry.document_id)
        } else {
            (
                crate::handover::origin(&meta.node, &meta.handovers).to_string(),
                meta.id,
            )
        };
        let _guard = self
            .reference_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.ensure_reference_index_unlocked()?;
        Ok(self
            .read_reference_record(&portable::identity_key(&author, &document_id))?
            .owners)
    }
    pub(crate) fn resolve_reference(
        &self,
        reference: &Reference,
    ) -> Result<Resolution, StoreError> {
        let candidates = self.received_by_identity(&reference.author, &reference.document_id)?;
        let mut versions: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
        for c in &candidates {
            versions
                .entry(c.entry.display_version())
                .or_default()
                .insert(c.entry.content_hash.clone());
        }
        let ambiguous = versions.values().any(|hashes| hashes.len() > 1);
        let unknown = reference.access.is_none();
        let mut result = Resolution {
            local_id: None,
            document_available: false,
            exact_version_available: if unknown { None } else { Some(false) },
            resolution: "missing",
            freshness: "unknown",
        };
        if ambiguous {
            result.resolution = "ambiguous";
            return Ok(result);
        }
        let latest = candidates.iter().max_by_key(|c| c.entry.display_version());
        let exact = reference.access.as_ref().and_then(|access| {
            candidates.iter().find(|c| {
                access.publication_hash.as_ref().map_or_else(
                    || access.content_hash == c.semantic_hash,
                    |hash| hash == &c.entry.content_hash,
                )
            })
        });
        if let Some(selected) = exact.or(latest) {
            result.local_id = Some(selected.meta.id.clone());
            result.document_available = true;
            result.exact_version_available = (!unknown).then_some(exact.is_some());
            result.resolution = if unknown {
                "unknown"
            } else if exact.is_some() {
                "exact"
            } else {
                "available"
            };
            if let (Some(access), Some(newest)) = (&reference.access, latest) {
                result.freshness = if access.publication_hash.as_ref().map_or_else(
                    || access.content_hash == newest.semantic_hash,
                    |h| h == &newest.entry.content_hash,
                ) {
                    "current"
                } else {
                    "outdated"
                };
            }
        } else {
            // A local original is eligible under its complete identity. A derivative's root is never consulted.
            match self.read_meta(&reference.document_id) {
                // REQ-PAP-394: a document handed over to this identity is still the
                // line its creator's references name.
                Ok(meta)
                    if !meta.immutable
                        && !meta.archived
                        && crate::handover::origin(&meta.node, &meta.handovers)
                            == reference.author =>
                {
                    let doc = self.read(&meta.id)?;
                    let hash = crate::local_sources::reference_graph::reference_content_hash(
                        &meta,
                        &doc.body_html,
                    );
                    let exact = reference
                        .access
                        .as_ref()
                        .is_some_and(|a| a.publication_hash.is_none() && a.content_hash == hash);
                    result.local_id = Some(meta.id);
                    result.document_available = true;
                    result.exact_version_available = (!unknown).then_some(exact);
                    result.resolution = if unknown {
                        "unknown"
                    } else if exact {
                        "exact"
                    } else {
                        "available"
                    };
                    result.freshness = reference.access.as_ref().map_or("unknown", |a| {
                        if a.content_hash == hash {
                            "current"
                        } else {
                            "outdated"
                        }
                    });
                }
                Ok(_) | Err(StoreError::NotFound) => (),
                Err(error) => return Err(error),
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_sources::reference_graph::ReferenceVersionState;
    use crate::portable_references::{tests::signed, Access};

    fn reference(entry: &crate::ledger::LedgerEntry) -> Reference {
        Reference {
            id: "edge-1".into(),
            document_id: entry.document_id.clone(),
            author: entry.author.clone(),
            title: "Target".into(),
            usage: "used".into(),
            access: None,
        }
    }
    #[test]
    fn ut_pap_631_receipts_resolve_durably_without_title_or_identity_leaks() {
        // CONFORMANCE: REQ-PAP-348 / UT-PAP-631
        // COUNTEREXAMPLE: arrival order, retry/restart or index loss loses edges, a derivative/title match resolves them, or each receipt scans the library.
        let sender = tempfile::tempdir().unwrap();
        let receiver = tempfile::tempdir().unwrap();
        let root = receiver.path().join("documents");
        let store = DocumentStore::new(root.clone(), "fa".repeat(32)).unwrap();
        let (b, entry) = signed(sender.path(), "target-42", "<p>Target</p>", None);
        let r = reference(&entry);
        let manifest = Manifest {
            schema: 1,
            references: vec![r.clone()],
        };
        let (a, _) = signed(sender.path(), "source-1", "<p>Source</p>", Some(&manifest));
        let received_a = store.import_received(a.as_bytes(), "plain", "").unwrap();
        assert_eq!(
            store.received_references(&received_a.id).unwrap(),
            Some(manifest.clone())
        );
        assert_eq!(store.resolve_reference(&r).unwrap().resolution, "missing");
        let decoy = store.create("Target", "plain", "").unwrap();
        assert_ne!(decoy.id, r.document_id);
        assert!(!store.resolve_reference(&r).unwrap().document_available);
        let other = tempfile::tempdir().unwrap();
        let isolated = DocumentStore::new(other.path().join("documents"), "fb".repeat(32)).unwrap();
        isolated.import_received(b.as_bytes(), "plain", "").unwrap();
        assert!(!store.resolve_reference(&r).unwrap().document_available);
        drop(store);
        let store = DocumentStore::new(root.clone(), "fa".repeat(32)).unwrap();
        super::super::repository::take_search_work();
        let received_b = store.import_received(b.as_bytes(), "plain", "").unwrap();
        assert_eq!(
            super::super::repository::take_search_work()[0],
            0,
            "ordinary arrival must not list the library"
        );
        let resolved = store.resolve_reference(&r).unwrap();
        assert_eq!(resolved.local_id, Some(received_b.id.clone()));
        assert!(resolved.document_available);
        assert_eq!(resolved.exact_version_available, None);
        assert_eq!(resolved.resolution, "unknown");
        assert_eq!(resolved.freshness, "unknown");
        assert_eq!(
            store.portable_incoming(&received_b.id).unwrap(),
            BTreeSet::from([received_a.id.clone()])
        );
        let count = store.list().unwrap().len();
        for _ in 0..3 {
            assert_eq!(
                store.import_received(a.as_bytes(), "plain", "").unwrap().id,
                received_a.id
            );
            assert_eq!(
                store.import_received(b.as_bytes(), "plain", "").unwrap().id,
                received_b.id
            );
        }
        assert_eq!(store.list().unwrap().len(), count);
        assert_eq!(
            fs::read(store.received_path(&received_a.id)).unwrap(),
            a.as_bytes()
        );
        let derivative = store.clone_document(&received_b.id, "").unwrap();
        assert_ne!(derivative.id, r.document_id);
        store.set_archived(&received_b.id, true, None).unwrap();
        assert_eq!(store.resolve_reference(&r).unwrap().resolution, "missing");
        store.set_archived(&received_b.id, false, None).unwrap();
        assert_eq!(
            store.resolve_reference(&r).unwrap().local_id,
            Some(received_b.id.clone())
        );
        fs::remove_dir_all(store.reference_index_root()).unwrap();
        assert_eq!(
            store.resolve_reference(&r).unwrap().local_id,
            Some(received_b.id.clone())
        );
        assert_eq!(
            store.portable_incoming(&received_b.id).unwrap(),
            BTreeSet::from([received_a.id.clone()])
        );
        let (_, wrong) = signed(
            &other.path().join("signer"),
            "target-42",
            "<p>Target</p>",
            None,
        );
        let mut wrong_r = r.clone();
        wrong_r.author = wrong.author;
        assert_eq!(
            store.resolve_reference(&wrong_r).unwrap().resolution,
            "missing"
        );
        fs::write(
            store.received_path(&received_b.id),
            b.replace("<p>Target</p>", "<p>Forged</p>"),
        )
        .unwrap();
        assert_eq!(store.resolve_reference(&r).unwrap().resolution, "missing");
        fs::write(store.received_path(&received_b.id), &b).unwrap();
        // B-first reconstructs independently, with exact artifact preservation.
        let received_b_first = isolated.import_received(b.as_bytes(), "plain", "").unwrap();
        let a_second = isolated.import_received(a.as_bytes(), "plain", "").unwrap();
        assert_eq!(
            isolated.resolve_reference(&r).unwrap().local_id,
            Some(received_b_first.id)
        );
        assert_eq!(
            isolated.received_references(&a_second.id).unwrap(),
            Some(manifest)
        );
        // A write failure never reports a successful receipt; retry repairs its own deterministic package.
        let (c, ce) = signed(sender.path(), "target-c", "<p>C</p>", None);
        let key = portable::identity_key(&ce.author, &ce.document_id);
        fs::create_dir_all(store.reference_record(&key)).unwrap();
        assert!(store.import_received(c.as_bytes(), "plain", "").is_err());
        fs::remove_dir_all(store.reference_record(&key)).unwrap();
        let c1 = store.import_received(c.as_bytes(), "plain", "").unwrap();
        let c2 = store.import_received(c.as_bytes(), "plain", "").unwrap();
        assert_eq!(c1.id, c2.id);
        // Invalid signed metadata is rejected before a package exists.
        let before = store.list().unwrap().len();
        assert!(store
            .import_received(
                a.replace("\"schema\":1", "\"schema\":999").as_bytes(),
                "plain",
                ""
            )
            .is_err());
        let (invalid, _) = signed(
            sender.path(),
            "malformed-structure",
            &format!(
                "{}{{\"schema\":999,\"references\":[]}}</script>",
                portable::OPEN
            ),
            None,
        );
        assert_eq!(
            crate::ledger::proof::verify_presented(invalid.as_bytes()).verdict,
            crate::ledger::proof::Verdict::Verified
        );
        assert!(store
            .import_received(invalid.as_bytes(), "plain", "")
            .is_err());
        assert_eq!(store.list().unwrap().len(), before);
    }
    #[test]
    fn ut_pap_632_reference_version_availability_is_separate_from_freshness() {
        // CONFORMANCE: REQ-PAP-349 / UT-PAP-632
        // COUNTEREXAMPLE: receiving version 2 pretends version 1 is present, overwrites evidence, navigates arbitrarily on colliding proofs, or merges historical source edges.
        let sender = tempfile::tempdir().unwrap();
        let receiver = tempfile::tempdir().unwrap();
        let store = DocumentStore::new(receiver.path().join("documents"), "fa".repeat(32)).unwrap();
        let (b1, e1) = signed(sender.path(), "target-1", "<p>One</p>", None);
        let (b2, _) = signed(sender.path(), "target-1", "<p>Two</p>", None);
        let v2 = store
            .import_received(b2.as_bytes(), "receiver-default", "")
            .unwrap();
        let mut r = reference(&e1);
        r.access = Some(Access {
            content_hash: "ab".repeat(32),
            version_state: ReferenceVersionState {
                kind: "published".into(),
                version: Some(e1.display_version()),
            },
            publication_hash: Some(e1.content_hash.clone()),
        });
        let missing = store.resolve_reference(&r).unwrap();
        assert_eq!(missing.local_id, Some(v2.id.clone()));
        assert!(missing.document_available);
        assert_eq!(missing.exact_version_available, Some(false));
        assert_eq!(missing.resolution, "available");
        assert_eq!(missing.freshness, "outdated");
        let m = Manifest {
            schema: 1,
            references: vec![r.clone()],
        };
        let (a, _) = signed(sender.path(), "source-1", "<p>A</p>", Some(&m));
        let am = store.import_received(a.as_bytes(), "plain", "").unwrap();
        let v1 = store
            .import_received(b1.as_bytes(), "receiver-default", "")
            .unwrap();
        let exact = store.resolve_reference(&r).unwrap();
        assert_eq!(exact.local_id, Some(v1.id.clone()));
        assert!(exact.document_available);
        assert_eq!(exact.exact_version_available, Some(true));
        assert_eq!(exact.resolution, "exact");
        assert_eq!(exact.freshness, "outdated");
        assert_eq!(fs::read(store.received_path(&am.id)).unwrap(), a.as_bytes());
        assert_eq!(store.received_references(&am.id).unwrap(), Some(m));
        store.set_archived(&v2.id, true, None).unwrap();
        assert_eq!(store.resolve_reference(&r).unwrap().freshness, "current");
        store.set_archived(&v1.id, true, None).unwrap();
        let missing = store.resolve_reference(&r).unwrap();
        assert!(!missing.document_available);
        assert_eq!(missing.exact_version_available, Some(false));
        assert_eq!(missing.resolution, "missing");
        assert_eq!(missing.freshness, "unknown");
        store.set_archived(&v1.id, false, None).unwrap();
        // Semantic-only legacy access can resolve content but never fabricates proof evidence.
        r.access.as_mut().unwrap().publication_hash = None;
        r.access.as_mut().unwrap().content_hash = store
            .reference_candidate(&v1.id)
            .unwrap()
            .unwrap()
            .semantic_hash;
        assert_eq!(store.resolve_reference(&r).unwrap().resolution, "exact");
        assert_eq!(r.access.as_ref().unwrap().publication_hash, None);
        let (a2, _) = signed(
            sender.path(),
            "source-1",
            "<p>A</p>",
            Some(&Manifest::default()),
        );
        let am2 = store.import_received(a2.as_bytes(), "plain", "").unwrap();
        assert!(store
            .received_references(&am2.id)
            .unwrap()
            .unwrap()
            .references
            .is_empty());
        assert_eq!(
            store
                .received_references(&am.id)
                .unwrap()
                .unwrap()
                .references
                .len(),
            1
        );
        // Same key can produce conflicting signed histories; don't choose a random branch.
        let fork = tempfile::tempdir().unwrap();
        fs::copy(sender.path().join("node.key"), fork.path().join("node.key")).unwrap();
        // A copy takes the destination folder's access on Windows (and may
        // widen the mode elsewhere); the key must be owner-only to load.
        crate::private_fs::owner_only_file(&fork.path().join("node.key")).unwrap();
        let (forged_history, _) = signed(fork.path(), "target-1", "<p>Conflict</p>", None);
        store
            .import_received(forged_history.as_bytes(), "plain", "")
            .unwrap();
        let ambiguous = store.resolve_reference(&r).unwrap();
        assert_eq!(ambiguous.resolution, "ambiguous");
        assert_eq!(ambiguous.local_id, None);
        assert!(!ambiguous.document_available);
        assert_eq!(ambiguous.exact_version_available, Some(false));
        assert_eq!(ambiguous.freshness, "unknown");
    }
    // CONFORMANCE: REQ-PAP-394 / UT-PAP-939
    // COUNTEREXAMPLE: a reference to X's document still calls X's version current after Y's next version arrived, Y's version is indexed under its own line, or its review source names X instead of the signer Y.
    #[test]
    fn ut_pap_939_references_follow_the_line_and_reviews_keep_the_signer() {
        use crate::handover::{HandoverStatement, LastPublication};
        use crate::ledger::{identity::NodeIdentity, proof, Ledger};
        let dir = tempfile::tempdir().unwrap();
        let key = |name: &str| {
            let profile = dir.path().join(name);
            std::fs::create_dir_all(&profile).unwrap();
            (
                NodeIdentity::load_or_generate(&profile.join("node.key")).unwrap(),
                Ledger::new(profile.join("ledger.jsonl")),
            )
        };
        let ((x, x_ledger), (y, y_ledger)) = (key("x"), key("y"));
        let doc = "abcdef01-0123456789abcdef0123456789abcdef";
        let html = |text: &str| {
            format!("<!doctype html><html><head><title>Plan</title><style data-papyrus-design=\"plain\"></style></head><body data-papyrus-body><p>{text}</p></body></html>")
        };
        let first_canonical = crate::share::canonical_html(&html("by X"));
        let first_entry = x_ledger
            .record(
                &x,
                doc,
                first_canonical.as_bytes(),
                crate::store::now_rfc3339(),
            )
            .unwrap();
        let first = proof::embed(&first_canonical, &first_entry).unwrap();
        let chain = vec![HandoverStatement::sign(
            &x,
            doc,
            &y.fingerprint(),
            None,
            LastPublication {
                version: Some(first_entry.display_version()),
                content_hash: Some(first_entry.content_hash.clone()),
            },
            crate::store::now_rfc3339(),
        )
        .unwrap()];
        let second_canonical = crate::share::canonical_html_with_handovers(&html("by Y"), &chain);
        let second_entry = y_ledger
            .record_with_peer_after_version_floor(
                &y,
                doc,
                second_canonical.as_bytes(),
                crate::store::now_rfc3339(),
                None,
                crate::ledger::DocumentVersionExpectation::Any,
                crate::handover::version_floor(&chain),
            )
            .unwrap();
        let second = proof::embed(&second_canonical, &second_entry).unwrap();

        let receiver = tempfile::tempdir().unwrap();
        let store = DocumentStore::new(receiver.path().join("documents"), "fe".repeat(32)).unwrap();
        let received_first = store
            .import_received(first.as_bytes(), "plain", "")
            .unwrap();
        let mut r = reference(&first_entry);
        r.access = Some(Access {
            content_hash: "ab".repeat(32),
            version_state: ReferenceVersionState {
                kind: "published".into(),
                version: Some(first_entry.display_version()),
            },
            publication_hash: Some(first_entry.content_hash.clone()),
        });
        let before = store.resolve_reference(&r).unwrap();
        assert_eq!((before.resolution, before.freshness), ("exact", "current"));

        let received_second = store
            .import_received(second.as_bytes(), "plain", "")
            .unwrap();
        let root = &received_second.pedigree.as_ref().unwrap().root;
        assert_eq!(root.node, y.fingerprint(), "the version keeps its signer");
        assert_eq!(root.line.as_deref(), Some(x.fingerprint().as_str()));
        assert_eq!(root.version, Some(1));
        assert_eq!(received_second.node, y.fingerprint());
        assert!(received_first
            .pedigree
            .as_ref()
            .unwrap()
            .root
            .line
            .is_none());
        let after = store.resolve_reference(&r).unwrap();
        assert_eq!(
            after.local_id,
            Some(received_first.id.clone()),
            "the exact version stays the one referenced"
        );
        assert_eq!((after.resolution, after.freshness), ("exact", "outdated"));
        let lines = store.received_by_identity(&x.fingerprint(), doc).unwrap();
        assert_eq!(lines.len(), 2, "both versions belong to X's line");
        assert!(store
            .received_by_identity(&y.fingerprint(), doc)
            .unwrap()
            .is_empty());
        // The same bytes again deduplicate.
        assert_eq!(
            store
                .import_received(second.as_bytes(), "plain", "")
                .unwrap()
                .id,
            received_second.id
        );
        // A review of Y's version goes to Y, who signed it.
        let source = crate::reviews::source_from_meta(&received_second).unwrap();
        assert_eq!(source.author, y.fingerprint());
        assert_eq!(source.version, 1);
    }
}
