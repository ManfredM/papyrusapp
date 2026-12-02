use super::*;

// REQ-PAP-314 / DET-PAP-309: sources belong to validated content, not fake documents.
pub(crate) fn content_source_dir(documents_root: &Path, id: &str) -> Option<PathBuf> {
    if !valid_id(id) {
        return None;
    }
    let document = documents_root.join(id);
    if document.join("meta.json").is_file() {
        return Some(document);
    }
    if id.starts_with("lib-") {
        let root = documents_root.parent()?.join("library-workspaces");
        let record: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("workspace.json")).ok()?).ok()?;
        if record["schema"] != 1 || record["view"]["id"] != id {
            return None;
        }
        let workspace = root.join("source-contexts").join(id);
        let owner: serde_json::Value =
            serde_json::from_slice(&fs::read(workspace.join("owner.json")).ok()?).ok()?;
        return (owner==serde_json::json!({"kind":"libraryWorkspace","id":id,"identity_ref":record["view"]["identity_ref"]})).then_some(workspace);
    }
    let workspace = documents_root
        .parent()?
        .join("style-workspaces/source-contexts")
        .join(id);
    let owner: serde_json::Value =
        serde_json::from_slice(&fs::read(workspace.join("owner.json")).ok()?).ok()?;
    (owner == serde_json::json!({"kind":"styleWorkspace","id":id})).then_some(workspace)
}

impl LocalSourceStore {
    /// REQ-PAP-083: the only catalogue projection a model may receive.
    pub fn list_model_context(&self, document_id: &str) -> Result<ChatSources, SourceError> {
        let mut state = self.list_labelled(document_id)?;
        state.sources.retain(|source| source.in_context);
        Ok(state)
    }

    pub fn set_context(
        &self,
        document_id: &str,
        source_id: &str,
        in_context: bool,
    ) -> Result<ChatSources, SourceError> {
        let guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.sources_path(document_id)?;
        let mut state: ChatSources = Self::read_json(&path)?;
        let source = state
            .sources
            .iter_mut()
            .find(|source| source.id == source_id)
            .ok_or(SourceError::SourceNotFound)?;
        if source.in_context != in_context {
            source.in_context = in_context;
            state.generation = state.generation.saturating_add(1);
            Self::write_json(&path, &state)?;
        }
        drop(guard);
        self.list_labelled(document_id)
    }

    /// Human-only authenticated preview. Parking restricts model authority,
    /// not the author's ability to open an attached source.
    pub fn managed_content_for_user(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<(ChatSource, Vec<u8>), SourceError> {
        let (_, source) = self.snapshot_any_source(document_id, source_id)?;
        if !source.is_managed_file() {
            return Err(SourceError::SourceNotFound);
        }
        let bytes = fs::read(self.managed_content_path(document_id, source_id)?)?;
        let digest = hex_digest(&bytes);
        if source.size != Some(bytes.len() as u64)
            || source.digest.as_deref() != Some(digest.as_str())
        {
            return Err(SourceError::Corrupt(
                "managed source bytes do not match their metadata".into(),
            ));
        }
        Ok((source, bytes))
    }

    pub(crate) fn snapshot_any_source(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<(u64, ChatSource), SourceError> {
        let state = self.list(document_id)?;
        // Issue #1434 / DD-173: `<folder source>/<document>` names a document
        // a library-folder source reaches now, resolved afresh every time.
        if let Some((folder, referenced)) = super::library_folders::split_derived_id(source_id) {
            let parent = state
                .sources
                .iter()
                .find(|source| source.id == folder && source.is_library_folder())
                .ok_or(SourceError::SourceNotFound)?;
            let derived = self.derived_document_source(document_id, parent, referenced)?;
            return Ok((state.generation, derived));
        }
        let source = state
            .sources
            .into_iter()
            .find(|source| source.id == source_id)
            .ok_or(SourceError::SourceNotFound)?;
        Ok((state.generation, source))
    }

    pub(crate) fn snapshot_source(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<(u64, ChatSource), SourceError> {
        let snapshot = self.snapshot_any_source(document_id, source_id)?;
        snapshot
            .1
            .in_context
            .then_some(snapshot)
            .ok_or(SourceError::SourceNotFound)
    }
}
