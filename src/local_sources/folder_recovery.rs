//! REQ-PAP-338 / DET-PAP-333: one atomic identity-local folder reassignment.
use super::*;
use std::collections::BTreeMap;
#[derive(Clone, Serialize, Deserialize)]
struct Replacement {
    path: String,
    name: String,
}
#[derive(Serialize, Deserialize)]
struct Overrides {
    schema: u32,
    generation: u64,
    references: BTreeMap<String, BTreeMap<String, Replacement>>,
}
impl Default for Overrides {
    fn default() -> Self {
        Self {
            schema: 1,
            generation: 0,
            references: BTreeMap::new(),
        }
    }
}
impl LocalSourceStore {
    /// DET-PAP-053: choosing a native folder creates only an opaque, expiring
    /// pending selection. It is not a chat capability until `Allow` consumes it.
    pub fn begin_folder_selection(
        &self,
        document_id: &str,
        directory: &Path,
        limits: &crate::local_search::SearchLimits,
    ) -> Result<FolderSelectionPrompt, SourceError> {
        self.document_dir(document_id)?;
        let canonical = directory.canonicalize().map_err(SourceError::Io)?;
        if !canonical.is_dir() {
            return Err(SourceError::InvalidPath(format!(
                "'{}' is not a directory",
                directory.display()
            )));
        }
        let request_id = random_id();
        let display = canonical.to_string_lossy().to_string();
        let prompt = FolderSelectionPrompt {
            request_id: request_id.clone(),
            name: canonical
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&display)
                .to_string(),
            path: display,
            // Measured here, before the question is put, because this is the one
            // moment the answer can still change: afterwards the folder is
            // attached, and a search of it can only report that it ran out.
            measured: crate::local_search::measure_folder(&canonical, limits),
        };
        let now = Instant::now();
        let mut pending = self
            .pending_folder_selections
            .lock()
            .expect("pending folder selection lock poisoned");
        pending
            .retain(|_, selection| now.duration_since(selection.created_at) < FOLDER_SELECTION_TTL);
        pending.insert(
            request_id,
            PendingFolderSelection {
                replacement: None,
                document_id: document_id.to_string(),
                items: vec![ChosenItem {
                    path: canonical,
                    kind: ChosenKind::Directory,
                }],
                created_at: now,
            },
        );
        Ok(prompt)
    }

    /// Issue #1424 / REQ-PAP-083: a chooser selection of folders and files
    /// becomes one opaque, expiring pending selection. Nothing is attached and
    /// nothing is readable until `Allow` consumes it.
    pub fn begin_source_selection(
        &self,
        document_id: &str,
        items: &[ChosenItem],
        limits: &crate::local_search::SearchLimits,
    ) -> Result<SourceSelectionPrompt, SourceError> {
        self.document_dir(document_id)?;
        let mut pending_items = Vec::with_capacity(items.len());
        let mut described = Vec::with_capacity(items.len());
        for item in items {
            let canonical = super::canonical_item(item)?;
            let display = canonical.to_string_lossy().to_string();
            described.push(SourceSelectionItem {
                name: canonical
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&display)
                    .to_string(),
                path: display,
                kind: match item.kind {
                    ChosenKind::Directory => "folder",
                    ChosenKind::File => "file",
                },
                measured: (item.kind == ChosenKind::Directory)
                    .then(|| crate::local_search::measure_folder(&canonical, limits)),
            });
            pending_items.push(ChosenItem {
                path: canonical,
                kind: item.kind,
            });
        }
        let request_id = random_id();
        let now = Instant::now();
        let mut pending = self
            .pending_folder_selections
            .lock()
            .expect("pending folder selection lock poisoned");
        pending
            .retain(|_, selection| now.duration_since(selection.created_at) < FOLDER_SELECTION_TTL);
        pending.insert(
            request_id.clone(),
            PendingFolderSelection {
                replacement: None,
                document_id: document_id.to_string(),
                items: pending_items,
                created_at: now,
            },
        );
        Ok(SourceSelectionPrompt {
            request_id,
            items: described,
        })
    }

    pub fn decide_folder_selection(
        &self,
        document_id: &str,
        request_id: &str,
        decision: FolderSelectionDecision,
    ) -> Result<ChatSources, SourceError> {
        self.document_dir(document_id)?;
        let now = Instant::now();
        let selection = {
            let mut pending = self
                .pending_folder_selections
                .lock()
                .expect("pending folder selection lock poisoned");
            pending.retain(|_, selection| {
                now.duration_since(selection.created_at) < FOLDER_SELECTION_TTL
            });
            // REQ-PAP-090: a foreign callback cannot consume the owner's decision.
            if !pending
                .get(request_id)
                .is_some_and(|selection| selection.document_id == document_id)
            {
                return Err(SourceError::FolderSelectionNotFound);
            }
            pending
                .remove(request_id)
                .expect("validated pending selection")
        };
        match decision {
            FolderSelectionDecision::Allow => {
                if let Some((source_id, expected)) = selection.replacement {
                    let replacement = selection
                        .items
                        .first()
                        .ok_or(SourceError::FolderSelectionNotFound)?;
                    self.replace_folder_references(
                        document_id,
                        &source_id,
                        &expected,
                        &replacement.path,
                    )?;
                    self.list_labelled(document_id)
                } else {
                    self.add_items(document_id, &selection.items)?;
                    self.list_labelled(document_id)
                }
            }
            FolderSelectionDecision::Cancel => self.list_labelled(document_id),
        }
    }

    fn folder_overrides(&self) -> Result<Overrides, SourceError> {
        let value: Overrides =
            Self::read_json(&self.documents_root.join("folder-reference-overrides.json"))?;
        if value.schema != 1 {
            return Err(SourceError::Corrupt(
                "unsupported folder override schema".into(),
            ));
        }
        Ok(value)
    }
    pub(super) fn project_folder_overrides(
        &self,
        id: &str,
        state: &mut ChatSources,
    ) -> Result<(), SourceError> {
        let overrides = self.folder_overrides()?;
        state.generation = state
            .generation
            .checked_add(overrides.generation)
            .ok_or_else(|| SourceError::Corrupt("folder generation overflow".into()))?;
        if let Some(entries) = overrides.references.get(id) {
            for source in &mut state.sources {
                if source.is_folder() {
                    if let Some(entry) = entries.get(&source.id) {
                        source.path = entry.path.clone();
                        source.name = entry.name.clone();
                    }
                }
            }
        }
        Ok(())
    }
    pub fn missing_folder_path(&self, id: &str, source_id: &str) -> Result<String, SourceError> {
        let (_, source) = self.snapshot_any_source(id, source_id)?;
        if !source.is_folder() {
            return Err(SourceError::SourceNotFound);
        }
        if self.reveal_folder_path(id, source_id).is_ok() {
            return Err(SourceError::InvalidPath(
                "the attached folder is still available".into(),
            ));
        }
        Ok(source.path)
    }
    pub fn begin_folder_replacement(
        &self,
        id: &str,
        source_id: &str,
        directory: &Path,
        limits: &crate::local_search::SearchLimits,
    ) -> Result<FolderSelectionPrompt, SourceError> {
        let expected = self.missing_folder_path(id, source_id)?;
        let prompt = self.begin_folder_selection(id, directory, limits)?;
        self.pending_folder_selections
            .lock()
            .expect("folder lock poisoned")
            .get_mut(&prompt.request_id)
            .expect("new selection")
            .replacement = Some((source_id.into(), expected));
        Ok(prompt)
    }
    pub(super) fn replace_folder_references(
        &self,
        id: &str,
        source_id: &str,
        expected: &str,
        directory: &Path,
    ) -> Result<(), SourceError> {
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        if self.missing_folder_path(id, source_id)? != expected {
            return Err(SourceError::Revoked);
        }
        let canonical = directory.canonicalize()?;
        if !canonical.is_dir() {
            return Err(SourceError::InvalidPath(
                "replacement folder is unavailable".into(),
            ));
        }
        let display = canonical.to_string_lossy().to_string();
        let name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&display)
            .to_string();
        let mut overrides = self.folder_overrides()?;
        // Preflight all catalogues before a single atomic registry promotion.
        for item in fs::read_dir(&self.documents_root)? {
            let item = item?;
            let owner = item.file_name().to_string_lossy().to_string();
            if !valid_id(&owner) || !item.file_type()?.is_dir() {
                continue;
            }
            let state = self.list(&owner)?;
            state
                .generation
                .checked_add(1)
                .ok_or_else(|| SourceError::Corrupt("folder generation overflow".into()))?;
            for source in state.sources {
                if source.is_folder() && source.path == expected {
                    overrides
                        .references
                        .entry(owner.clone())
                        .or_default()
                        .insert(
                            source.id,
                            Replacement {
                                path: display.clone(),
                                name: name.clone(),
                            },
                        );
                }
            }
        }
        overrides.generation = overrides
            .generation
            .checked_add(1)
            .ok_or_else(|| SourceError::Corrupt("folder generation overflow".into()))?;
        Self::write_json(
            &self.documents_root.join("folder-reference-overrides.json"),
            &overrides,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_610_shared_folder_replacement_is_atomic_scoped_and_durable() {
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-610
        // COUNTEREXAMPLE: a replacement leaves another owner on the missing path, activates parked sources, changes unrelated records, loses mapping on restart, or corrupt/stale/cancelled choices partially write.
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("documents");
        fs::create_dir(&root).unwrap();
        let store = crate::store::DocumentStore::new(root.clone(), "a".repeat(64)).unwrap();
        let a = store.create("A", "plain", "").unwrap();
        let b = store.create("B", "plain", "").unwrap();
        let c = store.create("C", "plain", "").unwrap();
        let old = base.join("old");
        let new = base.join("new");
        let other = base.join("other");
        for p in [&old, &new, &other] {
            fs::create_dir(p).unwrap();
        }
        fs::write(new.join("proof.txt"), "Replacement content").unwrap();
        let sources = LocalSourceStore::new(root.clone());
        let sa = sources.add(&a.id, &old).unwrap().sources.remove(0);
        let sb = sources.add(&b.id, &old).unwrap().sources.remove(0);
        sources.set_context(&b.id, &sb.id, false).unwrap();
        store.set_archived(&b.id, true, None).unwrap();
        sources.add(&c.id, &other).unwrap();
        let non_folder = sources
            .reference_document(&c.id, &a.id)
            .unwrap()
            .sources
            .into_iter()
            .find(|s| s.is_document())
            .unwrap();
        assert!(sources
            .begin_folder_replacement(
                &c.id,
                &non_folder.id,
                &new,
                &crate::local_search::SearchLimits::shipped()
            )
            .is_err());
        let unchanged = fs::read(root.join(&c.id).join("sources.json")).unwrap();
        let old_generation = sources.list(&a.id).unwrap().generation;
        assert!(sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &new,
                &crate::local_search::SearchLimits::shipped()
            )
            .is_err());
        fs::remove_dir(&old).unwrap();
        let cancelled = sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &new,
                &crate::local_search::SearchLimits::shipped(),
            )
            .unwrap();
        sources
            .decide_folder_selection(
                &a.id,
                &cancelled.request_id,
                FolderSelectionDecision::Cancel,
            )
            .unwrap();
        assert!(!root.join("folder-reference-overrides.json").exists());
        let expired = sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &new,
                &crate::local_search::SearchLimits::shipped(),
            )
            .unwrap();
        sources
            .pending_folder_selections
            .lock()
            .unwrap()
            .get_mut(&expired.request_id)
            .unwrap()
            .created_at -= FOLDER_SELECTION_TTL;
        assert!(sources
            .decide_folder_selection(&a.id, &expired.request_id, FolderSelectionDecision::Allow)
            .is_err());
        assert!(!root.join("folder-reference-overrides.json").exists());
        let choice = sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &new,
                &crate::local_search::SearchLimits::shipped(),
            )
            .unwrap();
        assert!(sources
            .decide_folder_selection(&b.id, &choice.request_id, FolderSelectionDecision::Allow)
            .is_err());
        sources
            .decide_folder_selection(&a.id, &choice.request_id, FolderSelectionDecision::Allow)
            .unwrap();
        assert!(sources
            .decide_folder_selection(&a.id, &choice.request_id, FolderSelectionDecision::Allow)
            .is_err());
        for (id, sid, active) in [(&a.id, &sa.id, true), (&b.id, &sb.id, false)] {
            let state = sources.list_labelled(id).unwrap();
            let source = &state.sources[0];
            assert_eq!(
                (
                    &source.id,
                    &source.path,
                    &source.name,
                    source.in_context,
                    source.available
                ),
                (
                    sid,
                    &new.to_string_lossy().to_string(),
                    &"new".into(),
                    active,
                    Some(true)
                )
            );
            assert_eq!(sources.reveal_folder_path(id, sid).unwrap(), new);
            assert_eq!(state.sources.len(), 1);
        }
        assert_eq!(
            fs::read(root.join(&c.id).join("sources.json")).unwrap(),
            unchanged
        );
        assert!(sources.ensure_generation(&a.id, old_generation).is_err());
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-610
        // COUNTEREXAMPLE: ordinary Allow/Cancel drops availability or returns a raw generation after shared recovery.
        let raw = fs::read(root.join(&a.id).join("sources.json")).unwrap();
        for decision in [
            FolderSelectionDecision::Allow,
            FolderSelectionDecision::Cancel,
        ] {
            let choice = sources
                .begin_folder_selection(&a.id, &new, &crate::local_search::SearchLimits::shipped())
                .unwrap();
            let result = sources
                .decide_folder_selection(&a.id, &choice.request_id, decision)
                .unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::to_value(sources.list_labelled(&a.id).unwrap()).unwrap()
            );
            assert_eq!(
                fs::read(root.join(&a.id).join("sources.json")).unwrap(),
                raw
            );
        }
        assert_eq!(sources.add(&a.id, &new).unwrap().sources.len(), 1);
        let read = sources.file_read(
            &a.id,
            &sa.id,
            "proof.txt",
            FileReadRange::Lines {
                start: 1,
                count: 10,
            },
        );
        assert!(read.result_text.contains("Replacement content"));
        assert_eq!(
            sources
                .file_read(
                    &b.id,
                    &sb.id,
                    "proof.txt",
                    FileReadRange::Lines {
                        start: 1,
                        count: 10
                    }
                )
                .disclosure
                .status,
            "refused"
        );
        let reopened = LocalSourceStore::new(root.clone());
        assert_eq!(
            sources.list_labelled(&a.id).unwrap(),
            reopened.list_labelled(&a.id).unwrap()
        );
        fs::remove_file(new.join("proof.txt")).unwrap();
        fs::remove_dir(&new).unwrap();
        let stale = sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &other,
                &crate::local_search::SearchLimits::shipped(),
            )
            .unwrap();
        let saved = fs::read(root.join("folder-reference-overrides.json")).unwrap();
        fs::create_dir(&new).unwrap();
        assert!(sources
            .decide_folder_selection(&a.id, &stale.request_id, FolderSelectionDecision::Allow)
            .is_err());
        assert_eq!(
            fs::read(root.join("folder-reference-overrides.json")).unwrap(),
            saved
        );
        fs::remove_dir(&new).unwrap();
        let gone = base.join("gone");
        fs::create_dir(&gone).unwrap();
        let choice = sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &gone,
                &crate::local_search::SearchLimits::shipped(),
            )
            .unwrap();
        fs::remove_dir(gone).unwrap();
        assert!(sources
            .decide_folder_selection(&a.id, &choice.request_id, FolderSelectionDecision::Allow)
            .is_err());
        assert_eq!(
            fs::read(root.join("folder-reference-overrides.json")).unwrap(),
            saved
        );
        let corrupt_choice = sources
            .begin_folder_replacement(
                &a.id,
                &sa.id,
                &other,
                &crate::local_search::SearchLimits::shipped(),
            )
            .unwrap();
        fs::write(root.join(&c.id).join("sources.json"), "{broken").unwrap();
        assert!(sources
            .decide_folder_selection(
                &a.id,
                &corrupt_choice.request_id,
                FolderSelectionDecision::Allow
            )
            .is_err());
        assert_eq!(
            fs::read(root.join("folder-reference-overrides.json")).unwrap(),
            saved
        );
        fs::write(root.join(&c.id).join("sources.json"), &unchanged).unwrap();
        fs::write(
            root.join("folder-reference-overrides.json"),
            r#"{"schema":2,"generation":0,"references":{}}"#,
        )
        .unwrap();
        assert!(reopened.list(&a.id).is_err());
        assert_eq!(
            fs::read_to_string(root.join("folder-reference-overrides.json")).unwrap(),
            r#"{"schema":2,"generation":0,"references":{}}"#
        );
        fs::write(root.join("folder-reference-overrides.json"), "{broken").unwrap();
        assert!(reopened.list(&a.id).is_err());
        assert_eq!(
            fs::read_to_string(root.join("folder-reference-overrides.json")).unwrap(),
            "{broken"
        );
    }
}
