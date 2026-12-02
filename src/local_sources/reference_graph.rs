//! REQ-PAP-338 / DET-PAP-333: identity-local graph and durable reference provenance.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReferenceVersionState {
    pub kind: String,
    pub version: Option<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReferenceAccessVersion {
    pub document_id: String,
    pub content_hash: String,
    pub version_state: ReferenceVersionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication_hash: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct ReferenceAccessFile {
    schema: u32,
    sources: BTreeMap<String, ReferenceAccessVersion>,
}
impl Default for ReferenceAccessFile {
    fn default() -> Self {
        Self {
            schema: 1,
            sources: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
thread_local! {
    static INCOMING_IO: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
    static INCOMING_SCANS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn note_incoming_read() {
    #[cfg(test)]
    INCOMING_IO.with(|io| {
        let (reads, writes) = io.get();
        io.set((reads + 1, writes));
    });
}

fn note_incoming_write() {
    #[cfg(test)]
    INCOMING_IO.with(|io| {
        let (reads, writes) = io.get();
        io.set((reads, writes + 1));
    });
}

fn note_incoming_scan() {
    #[cfg(test)]
    INCOMING_SCANS.with(|scans| scans.set(scans.get() + 1));
}

#[cfg(test)]
pub(crate) fn take_incoming_io() -> (u64, u64) {
    INCOMING_IO.with(|io| io.replace((0, 0)))
}

#[cfg(test)]
pub(crate) fn take_incoming_scans() -> u64 {
    INCOMING_SCANS.with(|scans| scans.replace(0))
}

pub fn reference_content_hash(meta: &crate::store::DocumentMeta, body: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(meta.design.as_bytes());
    hash.update([0]);
    hash.update(body.as_bytes());
    crate::store::hex(&hash.finalize())
}
impl LocalSourceStore {
    /// REQ-PAP-338: who references one document. One file per target, so a
    /// graph open and a single attach do not read the rest of the library.
    fn legacy_incoming_path(&self) -> Option<PathBuf> {
        self.documents_root
            .parent()
            .map(|profile| profile.join("reference-incoming.json"))
    }

    pub(crate) fn incoming_record_path(&self, target: &str) -> Option<PathBuf> {
        if !crate::store::valid_id(target) {
            return None;
        }
        self.documents_root.parent().map(|profile| {
            profile
                .join("reference-incoming")
                .join(format!("{target}.json"))
        })
    }

    fn read_incoming_owners(&self, target: &str) -> Result<BTreeSet<String>, SourceError> {
        #[derive(serde::Deserialize, Default)]
        struct File {
            #[serde(default)]
            schema: u32,
            #[serde(default)]
            owners: BTreeSet<String>,
        }
        let Some(path) = self.incoming_record_path(target) else {
            return Ok(BTreeSet::new());
        };
        if !path.exists() {
            return Ok(BTreeSet::new());
        }
        let bytes = fs::read(&path)?;
        note_incoming_read();
        let file: File = serde_json::from_slice(&bytes)
            .map_err(|error| SourceError::Corrupt(format!("corrupt reference index: {error}")))?;
        if file.schema != 1 {
            return Err(SourceError::Corrupt(
                "unsupported reference index schema".into(),
            ));
        }
        Ok(file.owners)
    }

    fn write_incoming_owners(
        &self,
        target: &str,
        owners: &BTreeSet<String>,
    ) -> Result<(), SourceError> {
        let Some(path) = self.incoming_record_path(target) else {
            return Ok(());
        };
        if owners.is_empty() {
            if path.exists() {
                fs::remove_file(&path)?;
                note_incoming_write();
            }
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        #[derive(serde::Serialize)]
        struct File<'a> {
            schema: u32,
            owners: &'a BTreeSet<String>,
        }
        Self::write_json(&path, &File { schema: 1, owners })?;
        note_incoming_write();
        Ok(())
    }

    /// Split the retired whole-library file once. Later reads never open it.
    fn migrate_legacy_incoming(&self) -> Result<(), SourceError> {
        #[derive(serde::Deserialize, Default)]
        struct File {
            #[serde(default)]
            schema: u32,
            #[serde(default)]
            by_target: BTreeMap<String, BTreeSet<String>>,
        }
        let Some(path) = self.legacy_incoming_path() else {
            return Ok(());
        };
        if !path.exists() {
            return Ok(());
        }
        let bytes = fs::read(&path)?;
        note_incoming_read();
        let file: File = serde_json::from_slice(&bytes)
            .map_err(|error| SourceError::Corrupt(format!("corrupt reference index: {error}")))?;
        if file.schema != 0 && file.schema != 1 {
            return Err(SourceError::Corrupt(
                "unsupported reference index schema".into(),
            ));
        }
        for (target, owners) in file.by_target {
            let mut current = self.read_incoming_owners(&target)?;
            current.extend(owners);
            self.write_incoming_owners(&target, &current)?;
        }
        fs::remove_file(path)?;
        Ok(())
    }

    fn incoming_ready_path(&self) -> Option<PathBuf> {
        self.documents_root
            .parent()
            .map(|profile| profile.join("reference-incoming").join("ready"))
    }

    /// One pass over saved catalogues when no incoming records have been built.
    /// `ready` is written last, so a failed pass is repeated rather than trusted.
    fn ensure_incoming_recorded(&self) -> Result<(), SourceError> {
        let Some(ready) = self.incoming_ready_path() else {
            return Ok(());
        };
        if ready.exists() {
            return Ok(());
        }
        note_incoming_scan();
        let mut discovered: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let entries = match std::fs::read_dir(&self.documents_root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.mark_incoming_ready();
            }
            Err(error) => return Err(SourceError::Io(error)),
        };
        for entry in entries {
            let entry = entry.map_err(SourceError::Io)?;
            if !entry.path().is_dir() {
                continue;
            }
            let Some(owner) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !crate::store::valid_id(&owner) {
                continue;
            }
            let sources_path = entry.path().join("sources.json");
            if !sources_path.exists() {
                continue;
            }
            let state: ChatSources = Self::read_json(&sources_path)?;
            for source in state.sources {
                let Some(target) = source.referenced_document() else {
                    continue;
                };
                if crate::store::valid_id(target) {
                    discovered
                        .entry(target.to_string())
                        .or_default()
                        .insert(owner.clone());
                }
            }
        }
        for (target, owners) in discovered {
            let mut current = self.read_incoming_owners(&target)?;
            current.extend(owners);
            self.write_incoming_owners(&target, &current)?;
        }
        self.migrate_legacy_incoming()?;
        self.mark_incoming_ready()
    }

    fn mark_incoming_ready(&self) -> Result<(), SourceError> {
        let Some(ready) = self.incoming_ready_path() else {
            return Ok(());
        };
        if let Some(parent) = ready.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&ready, b"1")?;
        Ok(())
    }

    pub(super) fn record_incoming(&self, owner: &str, target: &str) -> Result<(), SourceError> {
        self.ensure_incoming_recorded()?;
        let mut owners = self.read_incoming_owners(target)?;
        owners.insert(owner.to_string());
        self.write_incoming_owners(target, &owners)
    }

    pub(super) fn forget_incoming(&self, owner: &str, target: &str) -> Result<(), SourceError> {
        self.ensure_incoming_recorded()?;
        let mut owners = self.read_incoming_owners(target)?;
        owners.remove(owner);
        self.write_incoming_owners(target, &owners)
    }

    pub(crate) fn incoming_owners(&self, target: &str) -> Result<BTreeSet<String>, SourceError> {
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        self.ensure_incoming_recorded()?;
        self.read_incoming_owners(target)
    }

    pub fn with_ledger(mut self, ledger: std::sync::Arc<crate::ledger::Ledger>) -> Self {
        self.reference_ledger = Some(ledger);
        self
    }
    pub fn reference_version_state(
        &self,
        meta: &crate::store::DocumentMeta,
    ) -> Result<ReferenceVersionState, SourceError> {
        if meta.immutable {
            return Ok(ReferenceVersionState {
                kind: "received".into(),
                version: meta.pedigree.as_ref().and_then(|p| p.root.version),
            });
        }
        let Some(ledger) = &self.reference_ledger else {
            return Ok(ReferenceVersionState {
                kind: "initial".into(),
                version: None,
            });
        };
        let entry = ledger
            .latest_for(&meta.id)
            .map_err(|e| SourceError::Corrupt(e.to_string()))?;
        let Some(entry) = entry else {
            return Ok(ReferenceVersionState {
                kind: "initial".into(),
                version: None,
            });
        };
        let version = ledger
            .version_for_entry(&entry)
            .map_err(|e| SourceError::Corrupt(e.to_string()))?;
        let standalone = fs::read_to_string(self.document_dir(&meta.id)?.join("document.html"))?;
        let matches = crate::ledger::verify_document(
            self.canonical_with_references(&meta.id, &standalone)?
                .as_bytes(),
            &entry,
        )
        .is_ok();
        let kind = if ledger.verify_selected().is_err() {
            "invalid"
        } else if matches {
            "published"
        } else {
            "modified"
        };
        Ok(ReferenceVersionState {
            kind: kind.into(),
            version: Some(version),
        })
    }
    fn reference_snapshot(
        &self,
        source: &ChatSource,
    ) -> Result<ReferenceAccessVersion, SourceError> {
        let id = source
            .referenced_document()
            .ok_or(SourceError::SourceNotFound)?;
        let (meta, body) = self.referenced_package(id)?;
        if meta.archived {
            return Err(SourceError::ReferenceArchived);
        }
        let version_state = self.reference_version_state(&meta)?;
        let publication_hash = if matches!(version_state.kind.as_str(), "received" | "published") {
            let artifact = if meta.immutable {
                Some(fs::read_to_string(
                    self.document_dir(id)?.join("received.html"),
                )?)
            } else if let Some(ledger) = &self.reference_ledger {
                ledger
                    .latest_for(id)
                    .map_err(|e| SourceError::Corrupt(e.to_string()))?
                    .map(|entry| {
                        fs::read_to_string(
                            self.document_dir(id)
                                .expect("validated id")
                                .join("published")
                                .join(format!("{}.html", entry.index)),
                        )
                    })
                    .transpose()?
            } else {
                None
            };
            artifact.and_then(|artifact| {
                let proof = crate::ledger::proof::verify_presented(artifact.as_bytes());
                (proof.verdict == crate::ledger::proof::Verdict::Verified)
                    .then(|| proof.entry.expect("verified entry").content_hash)
            })
        } else {
            None
        };
        Ok(ReferenceAccessVersion {
            document_id: id.into(),
            content_hash: reference_content_hash(&meta, &body),
            version_state,
            publication_hash,
        })
    }

    fn reference_access_file(&self, document_id: &str) -> Result<ReferenceAccessFile, SourceError> {
        let file: ReferenceAccessFile = Self::read_json(
            &self
                .document_dir(document_id)?
                .join("reference-access.json"),
        )?;
        if file.schema != 1 {
            return Err(SourceError::Corrupt(
                "unsupported reference-access schema".into(),
            ));
        }
        Ok(file)
    }
    pub fn reference_access_versions(
        &self,
        document_id: &str,
    ) -> Result<BTreeMap<String, ReferenceAccessVersion>, SourceError> {
        Ok(self.reference_access_file(document_id)?.sources)
    }
    pub(crate) fn reference_access_snapshots(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Vec<(ChatSource, ReferenceAccessVersion)> {
        self.list_model_context(document_id)
            .map(|state| {
                state
                    .sources
                    .into_iter()
                    .filter(|s| source_id == "*" || s.id == source_id)
                    .filter_map(|s| {
                        self.reference_snapshot(&s)
                            .ok()
                            .map(|snapshot| (s, snapshot))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    pub(crate) fn persist_stable_reference_access(
        &self,
        document_id: &str,
        snapshots: Vec<(ChatSource, ReferenceAccessVersion)>,
    ) -> Result<(), SourceError> {
        if snapshots.is_empty() {
            return Ok(());
        }
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let active = self.list(document_id)?;
        let mut file = self.reference_access_file(document_id)?;
        let mut changed = false;
        for (source, before) in snapshots {
            if !active
                .sources
                .iter()
                .any(|s| s.id == source.id && s.path == source.path && s.in_context)
            {
                continue;
            }
            if self.reference_snapshot(&source).ok().as_ref() == Some(&before) {
                changed |= file.sources.get(&source.id) != Some(&before);
                file.sources.insert(source.id, before);
            }
        }
        if changed {
            Self::write_json(
                &self
                    .document_dir(document_id)?
                    .join("reference-access.json"),
                &file,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_610_reference_provenance_is_stable_durable_and_fail_closed() {
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-610
        // COUNTEREXAMPLE: graph inspection invents access evidence, parked/refused/changed reads overwrite it, or corrupt evidence is silently reset.
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::store::DocumentStore::new(tmp.path().into(), "a".repeat(64)).unwrap();
        let owner = store.create("Owner", "plain", "").unwrap();
        let target = store.create("Target", "plain", "").unwrap();
        store
            .update(&target.id, None, Some("<p>First content</p>"), "", None)
            .unwrap();
        let sources = LocalSourceStore::new(tmp.path().into());
        let mut received = target.clone();
        received.immutable = true;
        assert_eq!(
            sources.reference_version_state(&received).unwrap(),
            ReferenceVersionState {
                kind: "received".into(),
                version: None
            }
        );
        received.pedigree = Some(crate::store::DocumentPedigree {
            schema: 1,
            relation: "received".into(),
            parent: None,
            root: crate::store::PedigreeRoot {
                line: None,
                node: target.node.clone(),
                document_id: target.id.clone(),
                version: Some(123456789),
                content_hash: "a".repeat(64),
            },
            recorded_at: target.created.clone(),
        });
        assert_eq!(
            sources.reference_version_state(&received).unwrap(),
            ReferenceVersionState {
                kind: "received".into(),
                version: Some(123456789)
            }
        );

        let source = sources
            .reference_document(&owner.id, &target.id)
            .unwrap()
            .sources
            .remove(0);
        assert!(sources
            .reference_access_versions(&owner.id)
            .unwrap()
            .is_empty());
        let capture = sources.reference_access_snapshots(&owner.id, &source.id);
        assert_eq!(capture.len(), 1);
        assert_eq!(
            capture[0].1.version_state,
            ReferenceVersionState {
                kind: "initial".into(),
                version: None
            }
        );
        sources
            .persist_stable_reference_access(&owner.id, capture.clone())
            .unwrap();
        assert_eq!(
            sources
                .reference_access_versions(&owner.id)
                .unwrap()
                .get(&source.id),
            Some(&capture[0].1)
        );
        let reopened = LocalSourceStore::new(tmp.path().into());
        assert_eq!(
            reopened.reference_access_versions(&owner.id).unwrap(),
            sources.reference_access_versions(&owner.id).unwrap()
        );
        store
            .update(&target.id, None, Some("<p>Changed content</p>"), "", None)
            .unwrap();
        sources
            .persist_stable_reference_access(&owner.id, capture.clone())
            .unwrap();
        assert_eq!(
            sources
                .reference_access_versions(&owner.id)
                .unwrap()
                .get(&source.id),
            Some(&capture[0].1)
        );
        let changed = sources.reference_access_snapshots(&owner.id, "*");
        assert_ne!(changed[0].1.content_hash, capture[0].1.content_hash);
        sources.set_context(&owner.id, &source.id, false).unwrap();
        assert!(sources
            .reference_access_snapshots(&owner.id, "*")
            .is_empty());
        sources
            .persist_stable_reference_access(&owner.id, changed.clone())
            .unwrap();
        assert_eq!(
            sources
                .reference_access_versions(&owner.id)
                .unwrap()
                .get(&source.id),
            Some(&capture[0].1)
        );
        sources.set_context(&owner.id, &source.id, true).unwrap();
        let path = tmp.path().join(&owner.id).join("reference-access.json");
        for bad in ["{broken", "{\"schema\":2,\"sources\":{}}"] {
            fs::write(&path, bad).unwrap();
            assert!(sources.reference_access_versions(&owner.id).is_err());
            assert!(sources
                .persist_stable_reference_access(&owner.id, changed.clone())
                .is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::remove_file(path).unwrap();
        let read = sources.file_read(
            &owner.id,
            &source.id,
            "",
            FileReadRange::Lines {
                start: 1,
                count: 40,
            },
        );
        assert!(read.result_text.contains("Changed content"));
        assert_eq!(
            sources
                .reference_access_versions(&owner.id)
                .unwrap()
                .get(&source.id),
            Some(&changed[0].1)
        );
        sources.set_context(&owner.id, &source.id, false).unwrap();
        sources.file_read(
            &owner.id,
            &source.id,
            "",
            FileReadRange::Lines {
                start: 1,
                count: 40,
            },
        );
        assert_eq!(
            sources
                .reference_access_versions(&owner.id)
                .unwrap()
                .get(&source.id),
            Some(&changed[0].1)
        );
        let folder = tempfile::tempdir().unwrap();
        let folder_source = sources
            .add(&owner.id, folder.path())
            .unwrap()
            .sources
            .into_iter()
            .find(|s| s.is_folder())
            .unwrap();
        assert!(sources
            .reference_access_snapshots(&owner.id, &folder_source.id)
            .is_empty());
    }
}
