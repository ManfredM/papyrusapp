//! REQ-PAP-347 / DET-PAP-342: only supported document relationships leave the identity.
use super::*;
use crate::portable_references::{Access, Manifest, Reference};
use std::collections::BTreeMap;

impl LocalSourceStore {
    fn portable_identities_path(&self, owner: &str) -> Result<PathBuf, SourceError> {
        Ok(self.document_dir(owner)?.join("reference-identities.json"))
    }
    pub(super) fn remember_reference_identity(
        &self,
        owner: &str,
        source: &ChatSource,
    ) -> Result<(), SourceError> {
        let mut identities: BTreeMap<String, Reference> =
            Self::read_json(&self.portable_identities_path(owner)?)?;
        identities.insert(source.id.clone(), self.portable_reference_identity(source)?);
        Self::write_json(&self.portable_identities_path(owner)?, &identities)
    }
    fn portable_reference_identity(&self, source: &ChatSource) -> Result<Reference, SourceError> {
        let id = source
            .referenced_document()
            .ok_or(SourceError::SourceNotFound)?;
        let (meta, _) = self.referenced_package(id)?;
        let (document_id, author) = if meta.immutable {
            let html = fs::read(self.document_dir(id)?.join("received.html"))?;
            let proof = crate::ledger::proof::verify_presented(&html);
            if proof.verdict != crate::ledger::proof::Verdict::Verified {
                return Err(SourceError::Corrupt(
                    "reference target proof is invalid".into(),
                ));
            }
            let entry = proof.entry.expect("verified entry");
            // REQ-PAP-394: a reference names the document line, not the signer.
            let line = meta
                .pedigree
                .as_ref()
                .map(|pedigree| pedigree.root.line_author().to_string())
                .unwrap_or(entry.author);
            (entry.document_id, line)
        } else {
            let origin = crate::handover::origin(&meta.node, &meta.handovers).to_string();
            (meta.id, origin)
        };
        Ok(Reference {
            id: source.id.clone(),
            document_id,
            author,
            title: meta.title,
            usage: if source.in_context { "used" } else { "parked" }.into(),
            access: None,
        })
    }
    pub(crate) fn portable_manifest(&self, owner: &str) -> Result<Manifest, SourceError> {
        let identities: BTreeMap<String, Reference> =
            Self::read_json(&self.portable_identities_path(owner)?)?;
        let evidence = self.reference_access_versions(owner)?;
        let mut manifest = Manifest::default();
        for source in self.list(owner)?.sources {
            let Some(target) = source.referenced_document() else {
                continue;
            };
            let mut reference = match self.portable_reference_identity(&source) {
                Ok(reference) => reference,
                Err(SourceError::ReferenceMissing) => identities
                    .get(&source.id)
                    .cloned()
                    .ok_or(SourceError::ReferenceMissing)?,
                Err(error) => return Err(error),
            };
            reference.usage = if source.in_context { "used" } else { "parked" }.into();
            reference.access = evidence
                .get(&source.id)
                .filter(|e| e.document_id == target)
                .map(|e| Access {
                    content_hash: e.content_hash.clone(),
                    version_state: e.version_state.clone(),
                    publication_hash: e.publication_hash.clone(),
                });
            manifest.references.push(reference);
        }
        manifest
            .validate()
            .map_err(|e| SourceError::Corrupt(e.to_string()))?;
        Ok(manifest)
    }
    pub(crate) fn canonical_with_references(
        &self,
        owner: &str,
        standalone: &str,
    ) -> Result<String, SourceError> {
        // REQ-PAP-393 (issue #1488): a handed-over document carries its chain
        // inside the signed content of every publication.
        let handovers = match crate::store::read_document_metadata_at(&self.documents_root, owner) {
            Ok(meta) => meta.handovers,
            Err(crate::store::StoreError::NotFound) => Vec::new(),
            Err(error) => return Err(SourceError::Corrupt(error.to_string())),
        };
        crate::portable_references::embed(
            &crate::share::canonical_html_with_handovers(standalone, &handovers),
            &self.portable_manifest(owner)?,
        )
        .map_err(|e| SourceError::Corrupt(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_630_catalogue_projection_preserves_provenance_and_captured_evidence() {
        // CONFORMANCE: REQ-PAP-347 / UT-PAP-630
        // COUNTEREXAMPLE: parked references disappear, later target edits replace
        // access evidence, clone roots substitute for identity, or local paths escape.
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::store::DocumentStore::new(tmp.path().into(), "a".repeat(64)).unwrap();
        let sources = LocalSourceStore::new(tmp.path().into());
        let owner = store.create("Owner", "plain", "").unwrap();
        let target = store.create("Target", "plain", "").unwrap();
        let source = sources
            .reference_document(&owner.id, &target.id)
            .unwrap()
            .sources
            .remove(0);
        let snapshot = sources.reference_access_snapshots(&owner.id, &source.id);
        sources
            .persist_stable_reference_access(&owner.id, snapshot.clone())
            .unwrap();
        sources.set_context(&owner.id, &source.id, false).unwrap();
        store
            .update(&target.id, None, Some("<p>Later target</p>"), "", None)
            .unwrap();
        let clone = store.clone_document(&target.id, "").unwrap();
        sources.reference_document(&owner.id, &clone.id).unwrap();
        let folder = tempfile::tempdir().unwrap();
        sources.add(&owner.id, folder.path()).unwrap();
        let manifest = sources.portable_manifest(&owner.id).unwrap();
        assert_eq!(manifest.schema, 1);
        assert_eq!(manifest.references.len(), 2);
        let reference = manifest
            .references
            .iter()
            .find(|r| r.id == source.id)
            .unwrap();
        assert_eq!(reference.document_id, target.id);
        assert_eq!(reference.author, target.node);
        assert_eq!(reference.title, "Target");
        assert_eq!(reference.usage, "parked");
        let evidence = reference.access.as_ref().unwrap();
        assert_eq!(evidence.content_hash, snapshot[0].1.content_hash);
        assert_eq!(evidence.version_state, snapshot[0].1.version_state);
        assert_eq!(evidence.publication_hash, None);
        let cloned = manifest
            .references
            .iter()
            .find(|r| r.document_id == clone.id)
            .unwrap();
        assert_eq!(cloned.author, clone.node);
        assert_eq!(cloned.title, clone.title);
        assert_eq!(cloned.usage, "used");
        assert_eq!(cloned.access, None);
        let serialized = serde_json::to_string(&manifest).unwrap();
        assert!(!serialized.contains(folder.path().to_str().unwrap()));
        assert!(!serialized.contains(tmp.path().to_str().unwrap()));
        fs::remove_dir_all(tmp.path().join(&target.id)).unwrap();
        assert_eq!(sources.portable_manifest(&owner.id).unwrap(), manifest);
        // Missing legacy provenance cannot silently drop the unavailable target.
        fs::remove_file(sources.portable_identities_path(&owner.id).unwrap()).unwrap();
        assert!(sources.portable_manifest(&owner.id).is_err());
    }
}
