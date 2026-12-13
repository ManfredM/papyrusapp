//! One content/history/baseline aggregate, published by the workspace journal.
use super::*;
use crate::document_store::history::{
    ContentHistory, HistoryAction, HistoryKind, HistoryView, SnapshotChange, SnapshotContent,
};
use crate::store::StoreError;
use crate::style_workspace::content::WorkspaceContent;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ContentSnapshot {
    content: WorkspaceContent,
    digest: String,
}
impl ContentSnapshot {
    fn new(content: WorkspaceContent) -> Self {
        Self {
            digest: hash_json(&content),
            content,
        }
    }
}
impl SnapshotContent for ContentSnapshot {
    fn validate_history(&self) -> Result<(), StoreError> {
        if hash_json(&self.content) != self.digest {
            return Err(StoreError::Corrupt(
                "workspace history digest mismatch".into(),
            ));
        }
        self.content.validate_history()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WorkspaceDraft {
    pub content: WorkspaceContent,
    pub baseline: WorkspaceContent,
    pub revision: u64,
    pub published_versions: BTreeMap<String, u32>,
    pub history: ContentHistory<ContentSnapshot, HistoryKind>,
    #[serde(rename = "migrationProvenance")]
    pub source_provenance: serde_json::Value,
}

impl WorkspaceDraft {
    pub fn new(
        content: WorkspaceContent,
        baseline: WorkspaceContent,
        revision: u64,
        published_versions: BTreeMap<String, u32>,
        source_provenance: serde_json::Value,
    ) -> Result<Self, StyleWorkspaceError> {
        let draft = Self {
            content,
            baseline,
            revision,
            published_versions,
            history: ContentHistory::default(),
            source_provenance,
        };
        draft.validate()?;
        Ok(draft)
    }
    pub fn validate(&self) -> Result<(), StyleWorkspaceError> {
        self.content.validate()?;
        self.baseline.validate()?;
        self.history
            .validate()
            .map_err(|e| StyleWorkspaceError::Corrupt(e.to_string()))?;
        if self
            .published_versions
            .keys()
            .collect::<std::collections::BTreeSet<_>>()
            != self.baseline.styles.keys().collect()
            || self
                .published_versions
                .values()
                .any(|version| *version == 0)
        {
            return Err(StyleWorkspaceError::Corrupt(
                "published versions must exactly cover the saved style baseline".into(),
            ));
        }
        Ok(())
    }
    pub fn changed_styles(&self) -> Vec<String> {
        self.content
            .styles
            .keys()
            .filter(|id| {
                if self.content.styles.get(*id) != self.baseline.styles.get(*id) {
                    return true;
                }
                let owned = |content: &WorkspaceContent| {
                    content.source(id).ok().map(|mut source| {
                        for item in &mut source.items {
                            item.revision = 0;
                        }
                        source
                    })
                };
                owned(&self.content) != owned(&self.baseline)
            })
            .cloned()
            .collect()
    }
    pub fn history_view(&self) -> HistoryView {
        let action = |entry: &crate::document_store::history::HistoryEntry<
            SnapshotChange<ContentSnapshot>,
            HistoryKind,
        >| HistoryAction {
            kind: entry.kind,
            revision: self.revision.to_string(),
        };
        HistoryView {
            undo: self.history.undo().map(action),
            redo: self.history.redo().map(action),
        }
    }
    /// All tool calls remain provisional until this one logical-turn commit.
    pub fn commit_turn(
        &mut self,
        expected_revision: u64,
        mut after: WorkspaceContent,
        candidate_revision: u64,
    ) -> Result<bool, StyleWorkspaceError> {
        if self.revision != expected_revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        after.restore_unchanged_revisions(&self.content);
        self.validate()?;
        after.validate()?;
        if after == self.content {
            return Ok(false);
        }
        let revision = self
            .revision
            .max(candidate_revision)
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        self.history.append(
            ContentSnapshot::new(self.content.clone()),
            ContentSnapshot::new(after.clone()),
            HistoryKind::Assistant,
        );
        self.content = after;
        self.revision = revision;
        Ok(true)
    }
    pub fn delete_style(
        &mut self,
        expected_revision: u64,
        style_id: &str,
    ) -> Result<(), StyleWorkspaceError> {
        if self.revision != expected_revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        self.validate()?;
        let mut after = self.content.clone();
        after.remove_style(style_id)?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        self.history.append(
            ContentSnapshot::new(self.content.clone()),
            ContentSnapshot::new(after.clone()),
            HistoryKind::Direct,
        );
        self.content = after;
        self.revision = revision;
        Ok(())
    }
    pub fn rename_style(
        &mut self,
        expected_revision: u64,
        style_id: &str,
        label: &str,
    ) -> Result<bool, StyleWorkspaceError> {
        if self.revision != expected_revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        self.validate()?;
        if label.trim() != label || label.is_empty() || label.chars().count() > 120 {
            return Err(StyleWorkspaceError::InvalidInput(
                "style label must be trimmed and contain 1 to 120 characters".into(),
            ));
        }
        let current = self
            .content
            .styles
            .get(style_id)
            .ok_or_else(|| StyleWorkspaceError::InvalidInput("unknown style ID".into()))?;
        if current.label == label {
            return Ok(false);
        }
        let mut after = self.content.clone();
        after
            .styles
            .get_mut(style_id)
            .expect("style existence checked")
            .label = label.to_owned();
        after.validate()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        self.history.append(
            ContentSnapshot::new(self.content.clone()),
            ContentSnapshot::new(after.clone()),
            HistoryKind::Direct,
        );
        self.content = after;
        self.revision = revision;
        Ok(true)
    }
    pub fn reverse(
        &mut self,
        expected_revision: u64,
        redo: bool,
    ) -> Result<(), StyleWorkspaceError> {
        if self.revision != expected_revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        self.validate()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        let mut history = self.history.clone();
        let next = history
            .step(&ContentSnapshot::new(self.content.clone()), redo)
            .map_err(|e| StyleWorkspaceError::DependencyConflict(e.to_string()))?;
        self.content = next.content;
        self.history = history;
        self.revision = revision;
        Ok(())
    }
    /// The publisher calls this only after its catalogue generation is committed.
    /// Example-only saves use the same boundary without a catalogue generation.
    pub fn acknowledge_save(
        &mut self,
        versions: BTreeMap<String, u32>,
    ) -> Result<(), StyleWorkspaceError> {
        let mut next = self.clone();
        next.baseline = next.content.clone();
        next.published_versions = versions;
        next.history.clear();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        next.validate()?;
        *self = next;
        Ok(())
    }
    /// A release shipment is a new external baseline, not an author edit.
    /// Admission supplies complete validated content and advances published
    /// versions only for unchanged counterparts that already had one.
    pub(super) fn acknowledge_shipment(
        &mut self,
        content: WorkspaceContent,
        baseline: WorkspaceContent,
        versions: BTreeMap<String, u32>,
        provenance: serde_json::Value,
    ) -> Result<(), StyleWorkspaceError> {
        let mut next = self.clone();
        next.content = content;
        next.baseline = baseline;
        next.published_versions = versions;
        next.source_provenance = provenance;
        next.history.clear();
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        next.validate()?;
        *self = next;
        Ok(())
    }
    pub fn discard(&mut self) -> Result<(), StyleWorkspaceError> {
        self.validate()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        self.content = self.baseline.clone();
        self.history.clear();
        self.revision = revision;
        Ok(())
    }
}

impl StyleWorkspaceStore {
    pub(crate) fn rename_content_style(
        &self,
        workspace: &str,
        request: String,
        revision: u64,
        style_id: String,
        label: String,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace style rename");
        let mut snapshot = self.require(workspace)?;
        let hash = hash_json(&serde_json::json!({
            "action":"renameContentStyle",
            "revision":revision,
            "styleId":style_id,
            "label":label,
        }));
        if let Some(prior) = json_replay(&snapshot, &request, &hash)? {
            return Ok(prior);
        }
        if snapshot.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        let draft = snapshot
            .draft
            .as_mut()
            .ok_or(StyleWorkspaceError::NotFound)?;
        draft.rename_style(revision, &style_id, &label)?;
        snapshot.workspace.revision = draft.revision;
        let result = Envelope::ok(
            Some(request.clone()),
            snapshot.workspace.revision,
            Self::project_content(&snapshot)?,
        );
        json_store(&mut snapshot, request, hash, result.clone());
        self.commit(snapshot)?;
        Ok(result)
    }

    pub(crate) fn delete_content_style(
        &self,
        workspace: &str,
        request: String,
        revision: u64,
        style_id: String,
        confirmation: String,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace style deletion");
        let mut snapshot = self.require(workspace)?;
        let hash = hash_json(&serde_json::json!({
            "action":"deleteContentStyle",
            "revision":revision,
            "styleId":style_id,
            "confirmation":confirmation,
        }));
        if let Some(prior) = json_replay(&snapshot, &request, &hash)? {
            return Ok(prior);
        }
        if snapshot.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        let draft = snapshot
            .draft
            .as_mut()
            .ok_or(StyleWorkspaceError::NotFound)?;
        if draft.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        if snapshot.workspace.default_style_id.as_ref() == Some(&style_id) {
            return Err(StyleWorkspaceError::InvalidInput(
                "choose another default before deleting this style".into(),
            ));
        }
        let expected_action = format!("deleteStyle:{style_id}");
        if !snapshot
            .confirmations
            .get(&confirmation)
            .is_some_and(|record| {
                record.action == expected_action && record.revision == Some(revision)
            })
        {
            return Err(StyleWorkspaceError::InvalidInput(
                "style deletion requires a current style confirmation".into(),
            ));
        }
        draft.delete_style(revision, &style_id)?;
        snapshot.workspace.revision = draft.revision;
        snapshot.confirmations.remove(&confirmation);
        let result = Envelope::ok(
            Some(request.clone()),
            snapshot.workspace.revision,
            Self::project_content(&snapshot)?,
        );
        json_store(&mut snapshot, request, hash, result.clone());
        self.commit(snapshot)?;
        Ok(result)
    }

    /// Canonical composer persistence has no creation mode or placement authority.
    pub(crate) fn patch_content_draft_text(
        &self,
        workspace: &str,
        request: String,
        revision: u64,
        ordinary: String,
        comments: Option<Vec<serde_json::Value>>,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        validate_comment_drafts(&comments)?;
        let _guard = self.lock.lock().expect("workspace composer");
        let mut snapshot = self.require(workspace)?;
        let draft = snapshot
            .draft
            .as_ref()
            .ok_or(StyleWorkspaceError::NotFound)?;
        let content_revision = draft.revision;
        let hash = hash_json(
            &serde_json::json!({"action":"contentDraftText","revision":revision,"ordinary":ordinary,"comments":comments}),
        );
        if let Some(prior) = json_replay(&snapshot, &request, &hash)? {
            return Ok(prior);
        }
        let composer = &mut snapshot.workspace.composer_drafts;
        if composer.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        composer.revision = revision
            .checked_add(1)
            .ok_or(StyleWorkspaceError::LimitExceeded)?;
        composer.ordinary = ordinary;
        if let Some(comments) = comments {
            composer.comments = comments;
        }
        let data = serde_json::json!({"revision":composer.revision,"ordinary":composer.ordinary,"comments":composer.comments});
        let result = Envelope::ok(Some(request.clone()), content_revision, data);
        json_store(&mut snapshot, request, hash, result.clone());
        self.commit(snapshot)?;
        Ok(result)
    }
    pub(crate) fn content_view(
        &self,
        workspace: &str,
    ) -> Result<serde_json::Value, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace journal");
        let snapshot = self.require(workspace)?;
        Self::project_content(&snapshot)
    }
    pub(super) fn project_content(
        snapshot: &Snapshot,
    ) -> Result<serde_json::Value, StyleWorkspaceError> {
        let draft = snapshot.draft.as_ref().ok_or_else(|| {
            StyleWorkspaceError::InvalidInput("shared content not admitted".into())
        })?;
        draft.validate()?;
        let changed = draft.changed_styles();
        let styles=draft.content.styles.iter().map(|(id,style)|serde_json::json!({"id":id,"label":style.label,"description":style.description,
            "catalogueKey":style.catalogue_key,"revision":draft.revision,"baseVersion":draft.published_versions.get(id),
            "dirty":changed.contains(id),"pickerListed":!snapshot.workspace.picker_excluded_catalogue_keys.contains(&style.catalogue_key),
            "isDefault":snapshot.workspace.default_style_id.as_ref()==Some(id),"defaultEligible":draft.published_versions.contains_key(id),
            "effectiveSample":{"id":snapshot.workspace.id,"revision":draft.revision}})).collect::<Vec<_>>();
        Ok(
            serde_json::json!({"id":snapshot.workspace.id,"revision":draft.revision,
            "styles":styles,"dirty":draft.content!=draft.baseline,"defaultSampleHtml":draft.content.example_html,
            "modelSelection":snapshot.workspace.model_selection,"commentsEnabled":snapshot.workspace.comments_enabled,
            "defaultStyleId":snapshot.workspace.default_style_id,
            "composerDrafts":{"revision":snapshot.workspace.composer_drafts.revision,"ordinary":snapshot.workspace.composer_drafts.ordinary,"comments":snapshot.workspace.composer_drafts.comments},
            "catalogueRevision":snapshot.workspace.catalogue_revision,"content":draft.content,
            "history":draft.history_view(),"changedStyleIds":draft.changed_styles(),
            "publishedVersions":draft.published_versions,"activeTurnId":snapshot.workspace.active_turn_id}),
        )
    }
    pub(crate) fn content_specimen(
        &self,
        w: &str,
        id: &str,
        revision: u64,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace specimen");
        let s = self.require(w)?;
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        if draft.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        let source = draft.content.source(id)?;
        let compiled = crate::style_workspace::specimen::compile(
            &source,
            &draft.content.example_for_style(id)?,
        )?;
        Ok(Envelope::ok(
            None,
            revision,
            serde_json::json!({"styleId":id,"styleRevision":revision,"sampleId":w,"sampleRevision":revision,
            "html":compiled.html,"css":compiled.css,"scripts":compiled.scripts}),
        ))
    }
    pub(crate) fn content_preferences(
        &self,
        w: &str,
        request: String,
        revision: u64,
        changes: ContentPreferenceChanges,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let ContentPreferenceChanges {
            model,
            comments,
            picker_visibility,
            default_style_id,
        } = changes;
        let _guard = self.lock.lock().expect("workspace preferences");
        let mut s = self.require(w)?;
        let hash = hash_json(
            &serde_json::json!({"action":"preferences","revision":revision,"model":model,"comments":comments,"pickerVisibility":picker_visibility,"defaultStyleId":default_style_id}),
        );
        if let Some(prior) = json_replay(&s, &request, &hash)? {
            return Ok(prior);
        }
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        if draft.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        if s.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        if let Some(style_id) = default_style_id.as_ref() {
            if !draft.content.styles.contains_key(style_id) {
                return Err(StyleWorkspaceError::InvalidInput("unknown style ID".into()));
            }
            if !draft.published_versions.contains_key(style_id) {
                return Err(StyleWorkspaceError::InvalidInput(
                    "save this style before making it the default".into(),
                ));
            }
        }
        if picker_visibility
            .as_ref()
            .is_some_and(|(style_id, listed)| {
                !listed && s.workspace.default_style_id.as_ref() == Some(style_id)
            })
        {
            return Err(StyleWorkspaceError::InvalidInput(
                "choose another default before hiding this style".into(),
            ));
        }
        let picker_keys = picker_visibility
            .as_ref()
            .map(
                |(style_id, _)| -> Result<BTreeSet<String>, StyleWorkspaceError> {
                    let style = draft.content.styles.get(style_id).ok_or_else(|| {
                        StyleWorkspaceError::InvalidInput("unknown style ID".into())
                    })?;
                    let mut keys =
                        crate::style_workspace::builtins::shipped_catalogue_keys_for_local_style(
                            &draft.source_provenance,
                            style_id,
                        )?;
                    keys.insert(style.catalogue_key.clone());
                    Ok(keys)
                },
            )
            .transpose()?;
        let default_keys = default_style_id
            .as_ref()
            .map(
                |style_id| -> Result<BTreeSet<String>, StyleWorkspaceError> {
                    let style = draft.content.styles.get(style_id).ok_or_else(|| {
                        StyleWorkspaceError::InvalidInput("unknown style ID".into())
                    })?;
                    let mut keys =
                        crate::style_workspace::builtins::shipped_catalogue_keys_for_local_style(
                            &draft.source_provenance,
                            style_id,
                        )?;
                    keys.insert(style.catalogue_key.clone());
                    Ok(keys)
                },
            )
            .transpose()?;
        if let Some(model) = model {
            s.workspace.model_selection = model;
        }
        if let Some(comments) = comments {
            s.workspace.comments_enabled = comments;
        }
        if let Some(style_id) = default_style_id {
            s.workspace.default_style_id = Some(style_id);
            for key in default_keys.unwrap_or_default() {
                s.workspace.picker_excluded_catalogue_keys.remove(&key);
            }
        }
        if let (Some((_, listed)), Some(keys)) = (picker_visibility, picker_keys) {
            for key in keys {
                if listed {
                    s.workspace.picker_excluded_catalogue_keys.remove(&key);
                } else {
                    s.workspace.picker_excluded_catalogue_keys.insert(key);
                }
            }
        }
        let result = Envelope::ok(Some(request.clone()), revision, Self::project_content(&s)?);
        json_store(&mut s, request, hash, result.clone());
        self.commit(s)?;
        Ok(result)
    }
    pub(crate) fn close_content(
        &self,
        w: &str,
        request: String,
        revision: u64,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace close");
        let mut s = self.require(w)?;
        let hash = hash_json(&serde_json::json!({"action":"closeContent","revision":revision}));
        if let Some(prior) = json_replay(&s, &request, &hash)? {
            return Ok(prior);
        }
        let draft = s.draft.as_ref().ok_or(StyleWorkspaceError::NotFound)?;
        draft.validate()?;
        if draft.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        if s.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        if draft.content != draft.baseline {
            return Err(StyleWorkspaceError::DependencyConflict(
                "save or discard workspace changes before closing".into(),
            ));
        }
        let result = Envelope::ok(
            Some(request.clone()),
            revision,
            serde_json::json!({"closed":true}),
        );
        json_store(&mut s, request, hash, result.clone());
        self.commit(s)?;
        Ok(result)
    }
    pub(crate) fn discard_content(
        &self,
        w: &str,
        request: String,
        revision: u64,
        confirmation: String,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace discard");
        let mut s = self.require(w)?;
        let hash = hash_json(
            &serde_json::json!({"action":"discardContent","revision":revision,"confirmation":confirmation}),
        );
        if let Some(prior) = json_replay(&s, &request, &hash)? {
            return Ok(prior);
        }
        let draft = s.draft.as_mut().ok_or(StyleWorkspaceError::NotFound)?;
        if draft.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        if s.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        if !s
            .confirmations
            .get(&confirmation)
            .is_some_and(|c| c.action == "discard" && c.revision == Some(revision))
        {
            return Err(StyleWorkspaceError::InvalidInput(
                "discard requires a current owner confirmation".into(),
            ));
        }
        draft.discard()?;
        s.workspace.revision = draft.revision;
        s.confirmations.remove(&confirmation);
        let result = Envelope::ok(
            Some(request.clone()),
            s.workspace.revision,
            Self::project_content(&s)?,
        );
        json_store(&mut s, request, hash, result.clone());
        self.commit(s)?;
        Ok(result)
    }

    /// The caller obtains owner confirmation before Discard. Model tools do not
    /// expose this API. The action belongs to the request's idempotency identity.
    pub(crate) fn change_content_history(
        &self,
        workspace: &str,
        request: String,
        revision: u64,
        action: &str,
    ) -> Result<Envelope<serde_json::Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace journal");
        let mut snapshot = self.require(workspace)?;
        let hash = hash_json(&serde_json::json!({"action":action,"revision":revision}));
        if let Some(prior) = json_replay(&snapshot, &request, &hash)? {
            return Ok(prior);
        }
        if snapshot.workspace.active_turn_id.is_some() {
            return Err(StyleWorkspaceError::Busy);
        }
        let draft = snapshot.draft.as_mut().ok_or_else(|| {
            StyleWorkspaceError::InvalidInput("shared content not admitted".into())
        })?;
        if draft.revision != revision {
            return Err(StyleWorkspaceError::StaleRevision);
        }
        match action {
            "undo" => draft.reverse(revision, false)?,
            "redo" => draft.reverse(revision, true)?,
            "discard" => draft.discard()?,
            _ => {
                return Err(StyleWorkspaceError::InvalidInput(
                    "unknown workspace history action".into(),
                ))
            }
        }
        snapshot.workspace.revision = draft.revision;
        let result = Envelope::ok(
            Some(request.clone()),
            draft.revision,
            Self::project_content(&snapshot)?,
        );
        json_store(&mut snapshot, request, hash, result.clone());
        self.commit(snapshot)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style_workspace::content::ContentEdit;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn ut_pap_600_inline_style_rename_is_one_durable_direct_edit() {
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-600
        // COUNTEREXAMPLE: renaming changes a stable style identity or authored
        // payload, creates several undo entries, accepts an invalid label, loses
        // the draft on reopen, or advances an unrelated published version.
        let dir = tempfile::tempdir().unwrap();
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let opened = store
            .open_content(&catalogue, "open-rename".into())
            .unwrap();
        let workspace = opened.data.as_ref().unwrap()["id"].as_str().unwrap();
        let before = store.content_view(workspace).unwrap();
        let style_id = before["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Arctic Current")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let revision = before["revision"].as_u64().unwrap();
        let mut scalar_draft = store.require(workspace).unwrap().draft.unwrap();
        let scalar_label = "🎨".repeat(120);
        assert!(scalar_draft
            .rename_style(revision, &style_id, &scalar_label)
            .unwrap());
        assert_eq!(scalar_draft.content.styles[&style_id].label, scalar_label);
        assert!(matches!(
            store
                .require(workspace)
                .unwrap()
                .draft
                .unwrap()
                .rename_style(revision, &style_id, &"🎨".repeat(121),),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        let too_long = "x".repeat(121);
        for invalid in ["", " Aurora", "Aurora ", too_long.as_str()] {
            assert!(matches!(
                store.rename_content_style(
                    workspace,
                    format!("invalid-{invalid}"),
                    revision,
                    style_id.clone(),
                    invalid.to_owned(),
                ),
                Err(StyleWorkspaceError::InvalidInput(_))
            ));
        }
        assert!(matches!(
            store.rename_content_style(
                workspace,
                "unknown-rename".into(),
                revision,
                "missing".into(),
                "Missing style".into(),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert_eq!(store.content_view(workspace).unwrap(), before);
        let unchanged = store
            .rename_content_style(
                workspace,
                "unchanged-rename".into(),
                revision,
                style_id.clone(),
                "Arctic Current".into(),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(unchanged, before);
        let mut busy_snapshot = store.require(workspace).unwrap();
        busy_snapshot.workspace.active_turn_id = Some("running-turn".into());
        store.commit(busy_snapshot).unwrap();
        assert!(matches!(
            store.rename_content_style(
                workspace,
                "busy-rename".into(),
                revision,
                style_id.clone(),
                "Busy".into(),
            ),
            Err(StyleWorkspaceError::Busy)
        ));
        let mut idle_snapshot = store.require(workspace).unwrap();
        idle_snapshot.workspace.active_turn_id = None;
        store.commit(idle_snapshot).unwrap();
        assert_eq!(store.content_view(workspace).unwrap(), before);

        let renamed = store
            .rename_content_style(
                workspace,
                "rename-aurora".into(),
                revision,
                style_id.clone(),
                "Alpine Aurora".into(),
            )
            .unwrap()
            .data
            .unwrap();
        let mut expected_content = before["content"].clone();
        expected_content["styles"][&style_id]["label"] = json!("Alpine Aurora");
        assert_eq!(renamed["content"], expected_content);
        assert_eq!(renamed["revision"], revision + 1);
        assert_eq!(renamed["history"]["undo"]["kind"], "direct");
        assert!(renamed["history"]["redo"].is_null());
        assert_eq!(renamed["changedStyleIds"], json!([style_id]));
        for field in ["defaultStyleId", "modelSelection", "commentsEnabled"] {
            assert_eq!(renamed[field], before[field], "{field}");
        }
        let replay = store
            .rename_content_style(
                workspace,
                "rename-aurora".into(),
                revision,
                style_id.clone(),
                "Alpine Aurora".into(),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(replay, renamed);
        assert!(matches!(
            store.rename_content_style(
                workspace,
                "rename-aurora".into(),
                revision,
                style_id.clone(),
                "Different".into(),
            ),
            Err(StyleWorkspaceError::IdempotencyConflict)
        ));
        assert!(matches!(
            store.rename_content_style(
                workspace,
                "stale-rename".into(),
                revision,
                style_id.clone(),
                "Stale".into(),
            ),
            Err(StyleWorkspaceError::StaleRevision)
        ));

        drop(store);
        let reopened = StyleWorkspaceStore::new(dir.path()).unwrap();
        assert_eq!(reopened.content_view(workspace).unwrap(), renamed);
        let undone = reopened
            .change_content_history(
                workspace,
                "undo-rename".into(),
                renamed["revision"].as_u64().unwrap(),
                "undo",
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(undone["content"], before["content"]);
        let redone = reopened
            .change_content_history(
                workspace,
                "redo-rename".into(),
                undone["revision"].as_u64().unwrap(),
                "redo",
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(redone["content"], expected_content);

        let confirmation = reopened
            .issue_confirmation(
                workspace,
                "confirm-discard-rename".into(),
                redone["revision"].as_u64().unwrap(),
                "discard".into(),
            )
            .unwrap()
            .data
            .unwrap()["confirmationId"]
            .as_str()
            .unwrap()
            .to_owned();
        let discarded = reopened
            .discard_content(
                workspace,
                "discard-rename".into(),
                redone["revision"].as_u64().unwrap(),
                confirmation,
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(discarded["content"], before["content"]);
        assert!(discarded["history"]["undo"].is_null());
        let renamed_again = reopened
            .rename_content_style(
                workspace,
                "rename-after-discard".into(),
                discarded["revision"].as_u64().unwrap(),
                style_id.clone(),
                "Alpine Aurora".into(),
            )
            .unwrap()
            .data
            .unwrap();

        let expected_versions: BTreeMap<String, u32> =
            serde_json::from_value(renamed_again["publishedVersions"].clone()).unwrap();
        reopened
            .save_content(
                workspace,
                "save-rename".into(),
                renamed_again["revision"].as_u64().unwrap(),
                expected_versions.clone(),
                renamed_again["catalogueRevision"].as_u64().unwrap(),
            )
            .unwrap();
        let saved = reopened.content_view(workspace).unwrap();
        assert_eq!(saved["changedStyleIds"], json!([]));
        let saved_versions: BTreeMap<String, u32> =
            serde_json::from_value(saved["publishedVersions"].clone()).unwrap();
        for (id, version) in expected_versions {
            assert_eq!(saved_versions[&id], version + u32::from(id == style_id));
        }
        assert_eq!(
            saved["styles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|style| style["id"] == style_id)
                .unwrap()["label"],
            "Alpine Aurora"
        );
    }

    #[test]
    fn ut_pap_595_picker_inclusion_is_durable_preference() {
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-595
        // COUNTEREXAMPLE: exclusion dirties a style, changes a version, hides
        // only one catalogue twin, disappears on reopen, or a refusal mutates it.
        let dir = tempfile::tempdir().unwrap();
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let opened = store.open_content(&catalogue, "open".into()).unwrap();
        let workspace = opened.data.as_ref().unwrap()["id"].as_str().unwrap();
        let before = store.content_view(workspace).unwrap();
        let pop = before["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Electric Pop")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let hidden = store
            .content_preferences(
                workspace,
                "hide".into(),
                before["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, Some((pop.clone(), false)), None),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(
            hidden["styles"]
                .as_array()
                .unwrap()
                .iter()
                .find(|style| style["id"] == pop)
                .unwrap()["pickerListed"],
            false
        );
        for field in [
            "content",
            "dirty",
            "changedStyleIds",
            "history",
            "publishedVersions",
        ] {
            assert_eq!(hidden[field], before[field], "{field}");
        }
        let picker = store.picker_catalogue(&catalogue).unwrap();
        let twins = picker
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["label"] == "Electric Pop")
            .collect::<Vec<_>>();
        assert_eq!(twins.len(), 2);
        assert!(twins.iter().all(|entry| entry["listed"] == false));

        drop(store);
        let reopened = Arc::new(StyleWorkspaceStore::new(dir.path()).unwrap());
        let persisted = reopened
            .open_content(&catalogue, "reopen".into())
            .unwrap()
            .data
            .unwrap();
        assert_eq!(persisted, hidden);
        let active = reopened
            .begin_content_session(
                workspace,
                hidden["revision"].as_u64().unwrap(),
                None,
                None,
                Arc::new(|| true),
            )
            .unwrap();
        assert!(matches!(
            reopened.content_preferences(
                workspace,
                "busy".into(),
                hidden["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, Some((pop.clone(), true)), None),
            ),
            Err(StyleWorkspaceError::Busy)
        ));
        drop(active);
        assert_eq!(reopened.content_view(workspace).unwrap(), hidden);
        assert!(matches!(
            reopened.content_preferences(
                workspace,
                "stale".into(),
                hidden["revision"].as_u64().unwrap() + 1,
                ContentPreferenceChanges::new(None, None, Some((pop.clone(), true)), None),
            ),
            Err(StyleWorkspaceError::StaleRevision)
        ));
        assert!(matches!(
            reopened.content_preferences(
                workspace,
                "unknown".into(),
                hidden["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, Some(("missing".into(), true)), None,),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert_eq!(reopened.content_view(workspace).unwrap(), hidden);
        let shown = reopened
            .content_preferences(
                workspace,
                "show".into(),
                hidden["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, Some((pop, true)), None),
            )
            .unwrap()
            .data
            .unwrap();
        assert!(shown["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Electric Pop")
            .unwrap()["pickerListed"]
            .as_bool()
            .unwrap());
        assert!(reopened
            .picker_catalogue(&catalogue)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["label"] == "Electric Pop")
            .all(|entry| entry["listed"] == true));
    }

    #[test]
    fn ut_pap_598_default_style_is_saved_identity_preference() {
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-598
        // COUNTEREXAMPLE: an unsaved style becomes the default, draft bytes
        // leak into document creation, or the selected style can be hidden.
        let dir = tempfile::tempdir().unwrap();
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let opened = store
            .open_content(&catalogue, "open-default".into())
            .unwrap();
        let workspace = opened.data.as_ref().unwrap()["id"].as_str().unwrap();
        let initial = store.content_view(workspace).unwrap();
        assert!(initial["defaultStyleId"].is_null());
        assert_eq!(store.default_design_key(&catalogue).unwrap(), "plain");
        assert!(initial["styles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|style| style["defaultEligible"] == true && style["isDefault"] == false));
        let pop = initial["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Electric Pop")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut snapshot = store.require(workspace).unwrap();
        let initial_revision = initial["revision"].as_u64().unwrap();
        let edit: ContentEdit = serde_json::from_value(json!({
            "expectedRevision":initial_revision,
            "operations":[{"op":"createStyle","label":"Unsaved Wave","localKey":"unsaved","copyFromStyleId":pop}]
        }))
        .unwrap();
        let (candidate, changes) = snapshot
            .draft
            .as_ref()
            .unwrap()
            .content
            .edited(initial_revision, &edit, None)
            .unwrap();
        let unsaved = changes.created_ids["unsaved"].clone();
        let draft = snapshot.draft.as_mut().unwrap();
        draft
            .commit_turn(initial_revision, candidate, initial_revision)
            .unwrap();
        snapshot.workspace.revision = draft.revision;
        store.commit(snapshot).unwrap();
        let with_unsaved = store.content_view(workspace).unwrap();
        assert!(matches!(
            store.content_preferences(
                workspace,
                "unsaved-default".into(),
                with_unsaved["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, None, Some(unsaved)),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        let saved_view = store.content_view(workspace).unwrap();
        let before_content = store.require(workspace).unwrap().draft.unwrap();
        let selected = store
            .content_preferences(
                workspace,
                "select-default".into(),
                saved_view["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, None, Some(pop.clone())),
            )
            .unwrap();
        let retry = store
            .content_preferences(
                workspace,
                "select-default".into(),
                saved_view["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, None, Some(pop.clone())),
            )
            .unwrap();
        assert_eq!(retry, selected);
        let selected_view = selected.data.unwrap();
        assert_eq!(selected_view["defaultStyleId"], pop);
        assert_eq!(
            selected_view["styles"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|style| style["isDefault"] == true)
                .count(),
            1
        );
        let after_content = store.require(workspace).unwrap().draft.unwrap();
        assert_eq!(after_content.content, before_content.content);
        assert_eq!(after_content.history, before_content.history);
        assert_eq!(
            after_content.published_versions,
            before_content.published_versions
        );
        let published = store.published_catalogue(&catalogue).unwrap();
        let key = store.default_design_key(&published).unwrap();
        assert_eq!(key, format!("style-{pop}"));
        assert_eq!(
            published.css(&key).unwrap(),
            before_content.content.source(&pop).unwrap().css().unwrap()
        );
        assert!(matches!(
            store.content_preferences(
                workspace,
                "hide-default".into(),
                selected_view["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, Some((pop.clone(), false)), None),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        let unchanged = store.content_view(workspace).unwrap();
        for (request, revision, style_id, expected) in [
            (
                "unknown-default",
                selected_view["revision"].as_u64().unwrap(),
                "missing".to_owned(),
                "invalid",
            ),
            (
                "stale-default",
                selected_view["revision"].as_u64().unwrap() + 1,
                pop.clone(),
                "stale",
            ),
            (
                "select-default",
                selected_view["revision"].as_u64().unwrap(),
                "missing".to_owned(),
                "conflict",
            ),
        ] {
            let error = store
                .content_preferences(
                    workspace,
                    request.into(),
                    revision,
                    ContentPreferenceChanges::new(None, None, None, Some(style_id)),
                )
                .unwrap_err();
            assert!(match expected {
                "invalid" => matches!(error, StyleWorkspaceError::InvalidInput(_)),
                "stale" => matches!(error, StyleWorkspaceError::StaleRevision),
                "conflict" => matches!(error, StyleWorkspaceError::IdempotencyConflict),
                _ => false,
            });
            assert_eq!(store.content_view(workspace).unwrap(), unchanged);
        }
        let mut busy = store.require(workspace).unwrap();
        busy.workspace.active_turn_id = Some("running-turn".into());
        store.commit(busy).unwrap();
        let busy_view = store.content_view(workspace).unwrap();
        assert!(matches!(
            store.content_preferences(
                workspace,
                "busy-default".into(),
                selected_view["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, None, Some(pop.clone())),
            ),
            Err(StyleWorkspaceError::Busy)
        ));
        assert_eq!(store.content_view(workspace).unwrap(), busy_view);
        let mut idle = store.require(workspace).unwrap();
        idle.workspace.active_turn_id = None;
        store.commit(idle).unwrap();
        drop(store);
        let reopened = StyleWorkspaceStore::new(dir.path()).unwrap();
        let view = reopened.content_view(workspace).unwrap();
        assert_eq!(view["defaultStyleId"], pop);
        assert_eq!(reopened.default_design_key(&published).unwrap(), key);
        let confirmation = reopened
            .issue_confirmation(
                workspace,
                "confirm-delete-default".into(),
                view["revision"].as_u64().unwrap(),
                format!("deleteStyle:{pop}"),
            )
            .unwrap();
        assert!(matches!(
            reopened.delete_content_style(
                workspace,
                "delete-default".into(),
                view["revision"].as_u64().unwrap(),
                pop.clone(),
                confirmation.data.unwrap()["confirmationId"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert_eq!(reopened.content_view(workspace).unwrap(), view);
        let aurora = view["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Arctic Current")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let switched = reopened
            .content_preferences(
                workspace,
                "switch-default".into(),
                view["revision"].as_u64().unwrap(),
                ContentPreferenceChanges::new(None, None, None, Some(aurora.clone())),
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(switched["defaultStyleId"], aurora);
        assert_eq!(
            switched["styles"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|style| style["isDefault"] == true)
                .count(),
            1
        );
        assert!(switched["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["id"] == pop)
            .unwrap()["pickerListed"]
            .as_bool()
            .unwrap());
        let other_dir = tempfile::tempdir().unwrap();
        let other_identity = StyleWorkspaceStore::new(other_dir.path()).unwrap();
        assert_eq!(
            other_identity.default_design_key(&catalogue).unwrap(),
            "plain"
        );
    }

    #[test]
    fn ut_pap_598_default_style_view_and_set_by_key() {
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-598
        // CONFORMANCE: REQ-PAP-396 / UT-PAP-598
        // COUNTEREXAMPLE: reading an uninitialized profile writes disk, invalid
        // input initializes a workspace, unsaved renames leak into the view,
        // or setting a default style fails to unhide it or mutates content.
        let dir = tempfile::tempdir().unwrap();
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        assert!(
            !dir.path().join("style-workspaces").join("ACTIVE").exists(),
            "no workspace yet"
        );

        let initial_view = store.default_style_view(&catalogue).unwrap();
        assert!(!initial_view.explicit);
        assert_eq!(initial_view.default_style, "plain");
        assert!(!initial_view.styles.is_empty());
        assert!(
            !dir.path().join("style-workspaces").join("ACTIVE").exists(),
            "default_style_view on uninitialized profile writes nothing"
        );

        assert!(matches!(
            store.set_default_style_by_key(&catalogue, "not-a-style"),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert!(
            !dir.path().join("style-workspaces").join("ACTIVE").exists(),
            "invalid set_default_style_by_key on uninitialized profile writes nothing"
        );

        let initialized = store
            .set_default_style_by_key(&catalogue, "pop-art")
            .unwrap();
        assert!(initialized.explicit);
        assert!(initialized.default_style.starts_with("style-"));
        assert_eq!(
            initialized
                .styles
                .iter()
                .filter(|entry| entry.is_default)
                .count(),
            1
        );
        let pop_entry = initialized
            .styles
            .iter()
            .find(|entry| entry.label == "Electric Pop")
            .unwrap();
        assert_eq!(initialized.default_style, pop_entry.key);
        let labels = initialized
            .styles
            .iter()
            .map(|entry| entry.label.as_str())
            .collect::<Vec<_>>();
        let mut sorted_labels = labels.clone();
        sorted_labels.sort_by_key(|label| label.to_lowercase());
        assert_eq!(labels, sorted_labels);
        assert!(dir.path().join("style-workspaces").join("ACTIVE").exists());

        let opened = store.open_content(&catalogue, "reopen".into()).unwrap();
        let data = opened.data.unwrap();
        let workspace = data["id"].as_str().unwrap();
        let pop_id = data["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Electric Pop")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let aurora_id = data["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Arctic Current")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(data["defaultStyleId"], pop_id);
        assert!(!data["dirty"].as_bool().unwrap());

        // Unsaved draft renames and unsaved new styles do not leak into default_style_view.
        let renamed = store
            .rename_content_style(
                workspace,
                "draft-rename".into(),
                data["revision"].as_u64().unwrap(),
                pop_id.clone(),
                "Draft Pop Rename".into(),
            )
            .unwrap()
            .data
            .unwrap();
        let rev_after_rename = renamed["revision"].as_u64().unwrap();
        let mut with_unsaved = store.require(workspace).unwrap();
        let edit: ContentEdit = serde_json::from_value(json!({
            "expectedRevision": rev_after_rename,
            "operations": [{"op":"createStyle","label":"Unsaved Only","localKey":"unsaved","copyFromStyleId":pop_id}]
        }))
        .unwrap();
        let (candidate, changes) = with_unsaved
            .draft
            .as_ref()
            .unwrap()
            .content
            .edited(rev_after_rename, &edit, None)
            .unwrap();
        let unsaved_id = changes.created_ids["unsaved"].clone();
        let draft = with_unsaved.draft.as_mut().unwrap();
        draft
            .commit_turn(rev_after_rename, candidate, rev_after_rename)
            .unwrap();
        with_unsaved.workspace.revision = draft.revision;
        let rev_after_unsaved = draft.revision;
        store.commit(with_unsaved).unwrap();

        let isolated = store.default_style_view(&catalogue).unwrap();
        assert!(isolated
            .styles
            .iter()
            .any(|entry| entry.label == "Electric Pop"));
        assert!(!isolated
            .styles
            .iter()
            .any(|entry| entry.label == "Draft Pop Rename"));
        assert!(!isolated
            .styles
            .iter()
            .any(|entry| entry.label == "Unsaved Only"));
        assert!(matches!(
            store.set_default_style_by_key(&catalogue, &format!("style-{unsaved_id}")),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));

        // Setting a hidden style unhides it in picker_catalogue / workspace projection.
        store
            .content_preferences(
                workspace,
                "hide-aurora".into(),
                rev_after_unsaved,
                ContentPreferenceChanges::new(None, None, Some((aurora_id.clone(), false)), None),
            )
            .unwrap();
        let aurora_key = format!("style-{aurora_id}");
        let selected_aurora = store
            .set_default_style_by_key(&catalogue, &aurora_key)
            .unwrap();
        assert_eq!(selected_aurora.default_style, aurora_key);
        let after = store.content_view(workspace).unwrap();
        assert_eq!(after["defaultStyleId"], aurora_id);
        assert!(after["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["id"] == aurora_id)
            .unwrap()["pickerListed"]
            .as_bool()
            .unwrap());

        let mut busy = store.require(workspace).unwrap();
        busy.workspace.active_turn_id = Some("turn-busy".into());
        store.commit(busy).unwrap();
        assert!(matches!(
            store.set_default_style_by_key(&catalogue, "plain"),
            Err(StyleWorkspaceError::Busy)
        ));
    }

    #[test]
    fn ut_pap_597_confirmed_reversible_style_deletion() {
        // CONFORMANCE: REQ-PAP-313 / UT-PAP-597
        // COUNTEREXAMPLE: an absent, stale, wrong-style or consumed token
        // mutates content, deletion leaves definitions, or undo is incomplete.
        let dir = tempfile::tempdir().unwrap();
        let catalogue = DesignCatalog::load(Path::new("designs")).unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let opened = store
            .open_content(&catalogue, "open-delete".into())
            .unwrap();
        let workspace = opened.data.as_ref().unwrap()["id"].as_str().unwrap();
        let before = store.content_view(workspace).unwrap();
        let pop = before["styles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|style| style["label"] == "Electric Pop")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let revision = before["revision"].as_u64().unwrap();
        assert!(matches!(
            store.issue_confirmation(
                workspace,
                "unknown-style".into(),
                revision,
                "deleteStyle:missing".into(),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert!(matches!(
            store.delete_content_style(
                workspace,
                "missing-token".into(),
                revision,
                pop.clone(),
                "missing".into(),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert_eq!(store.content_view(workspace).unwrap(), before);
        let issued = store
            .issue_confirmation(
                workspace,
                "issue-delete".into(),
                revision,
                format!("deleteStyle:{pop}"),
            )
            .unwrap();
        let confirmation = issued.data.unwrap()["confirmationId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            store
                .issue_confirmation(
                    workspace,
                    "issue-delete-replay".into(),
                    revision,
                    format!("deleteStyle:{pop}"),
                )
                .unwrap()
                .data
                .unwrap()["action"],
            format!("deleteStyle:{pop}")
        );
        assert!(matches!(
            store.delete_content_style(
                workspace,
                "stale-delete".into(),
                revision + 1,
                pop.clone(),
                confirmation.clone(),
            ),
            Err(StyleWorkspaceError::StaleRevision)
        ));
        assert_eq!(store.content_view(workspace).unwrap(), before);
        assert!(matches!(
            store.delete_content_style(
                workspace,
                "wrong-style".into(),
                revision,
                before["styles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|style| style["id"] != pop)
                    .unwrap()["id"]
                    .as_str()
                    .unwrap()
                    .into(),
                confirmation.clone(),
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        assert_eq!(store.content_view(workspace).unwrap(), before);
        let deleted = store
            .delete_content_style(
                workspace,
                "delete-style".into(),
                revision,
                pop.clone(),
                confirmation.clone(),
            )
            .unwrap()
            .data
            .unwrap();
        assert!(deleted["content"]["styles"].get(&pop).is_none());
        assert!(deleted["content"]["elements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|element| element["definitionsByStyle"].get(&pop).is_none()));
        assert_eq!(deleted["history"]["undo"]["kind"], "direct");
        assert!(matches!(
            store.delete_content_style(
                workspace,
                "replay-token".into(),
                deleted["revision"].as_u64().unwrap(),
                pop.clone(),
                confirmation,
            ),
            Err(StyleWorkspaceError::InvalidInput(_))
        ));
        let undone = store
            .change_content_history(
                workspace,
                "undo-delete".into(),
                deleted["revision"].as_u64().unwrap(),
                "undo",
            )
            .unwrap()
            .data
            .unwrap();
        assert_eq!(undone["content"], before["content"]);
        let busy_revision = undone["revision"].as_u64().unwrap();
        let busy_confirmation = store
            .issue_confirmation(
                workspace,
                "issue-busy-delete".into(),
                busy_revision,
                format!("deleteStyle:{pop}"),
            )
            .unwrap()
            .data
            .unwrap()["confirmationId"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut busy = store.require(workspace).unwrap();
        busy.workspace.active_turn_id = Some("running-turn".into());
        store.commit(busy).unwrap();
        assert!(matches!(
            store.delete_content_style(
                workspace,
                "busy-delete".into(),
                busy_revision,
                pop.clone(),
                busy_confirmation,
            ),
            Err(StyleWorkspaceError::Busy)
        ));
        let mut idle = store.require(workspace).unwrap();
        idle.workspace.active_turn_id = None;
        store.commit(idle).unwrap();
        assert_eq!(
            store.content_view(workspace).unwrap()["content"],
            before["content"]
        );
        let redone = store
            .change_content_history(
                workspace,
                "redo-delete".into(),
                undone["revision"].as_u64().unwrap(),
                "redo",
            )
            .unwrap()
            .data
            .unwrap();
        assert!(redone["content"]["styles"].get(&pop).is_none());
    }

    #[test]
    fn ut_pap_590_inverse_calls_do_not_create_history_or_versions() {
        // CONFORMANCE: REQ-PAP-330 / UT-PAP-590
        // COUNTEREXAMPLE: two inverse calls retain provisional item revisions,
        // so an unchanged turn becomes dirty and consumes an undo entry.
        use crate::style_workspace::content::{ContentStyle, LogicalElement};
        use crate::style_workspace::{Foundation, ItemContent, StyleItem};
        let content = WorkspaceContent {
            styles: ["aurora", "editorial"]
                .into_iter()
                .map(|id| {
                    (
                        id.into(),
                        ContentStyle {
                            label: id.into(),
                            description: format!("{id} description"),
                            catalogue_key: id.into(),
                            item_order: vec!["foundation".into()],
                            foundation_order: vec!["foundation".into()],
                        },
                    )
                })
                .collect(),
            elements: vec![LogicalElement {
                id: "foundation".into(),
                label: "Typography".into(),
                definitions_by_style: ["aurora", "editorial"]
                    .into_iter()
                    .map(|id| {
                        (
                            id.into(),
                            StyleItem {
                                id: "foundation".into(),
                                name: format!("{id} typography"),
                                description: "Preserved".into(),
                                revision: 7,
                                content: ItemContent::Foundation(Foundation {
                                    css: "h1 { color: red; }".into(),
                                    tokens: vec![],
                                }),
                            },
                        )
                    })
                    .collect(),
            }],
            example_html: "<h1>Orchard</h1>".into(),
        };
        let versions = [("aurora".into(), 2), ("editorial".into(), 4)].into();
        let mut draft =
            WorkspaceDraft::new(content.clone(), content.clone(), 40, versions, json!({})).unwrap();
        let patch = |revision, old, new| {
            serde_json::from_value::<ContentEdit>(json!({
            "expectedRevision":revision,"operations":[{"op":"updateElement","elementId":"foundation",
            "target":{"all":true},"patch":[{"field":"css","old":old,"new":new}]}]
        })).unwrap()
        };
        let (forward, _) = content.edited(40, &patch(40, "red", "blue"), None).unwrap();
        let (inverse, _) = forward.edited(41, &patch(41, "blue", "red"), None).unwrap();
        assert!(!draft.commit_turn(40, inverse.clone(), 42).unwrap());
        assert_eq!(
            draft.revision, 40,
            "no-op does not advance durable revision"
        );
        assert_eq!(
            draft.content, content,
            "authored fields and item revisions remain exact"
        );
        assert!(draft.changed_styles().is_empty());
        assert!(draft.history.entries.is_empty());
        assert_eq!(draft.history.cursor, 0);
        assert_eq!(draft.published_versions["aurora"], 2);
        assert_eq!(draft.published_versions["editorial"], 4);
        let mut mixed = inverse;
        mixed.example_html = "<h1>Changed example</h1>".into();
        assert!(draft.commit_turn(40, mixed, 43).unwrap());
        assert_eq!(draft.history.entries.len(), 1);
        assert_eq!(draft.history.cursor, 1);
        assert_eq!(draft.content.example_html, "<h1>Changed example</h1>");
        for id in ["aurora", "editorial"] {
            assert_eq!(
                draft.content.elements[0].definitions_by_style[id].revision,
                7
            );
            assert_eq!(
                draft.content.source(id).unwrap(),
                content.source(id).unwrap()
            );
        }
        assert!(
            draft.changed_styles().is_empty(),
            "example-only change publishes no style"
        );
        draft.reverse(44, false).unwrap();
        assert_eq!(draft.content, content);
    }

    #[test]
    fn ut_pap_590_one_turn_one_history_boundary_and_exact_versions() {
        // CONFORMANCE: REQ-PAP-330 / UT-PAP-590
        // CONFORMANCE: REQ-PAP-317 / UT-PAP-577
        // COUNTEREXAMPLE: a multi-call conversation creates multiple undo entries,
        // undo restores old write authority, or Save/Discard retains old history.
        let mut draft = WorkspaceDraft::new(
            WorkspaceContent::default(),
            WorkspaceContent::default(),
            1,
            BTreeMap::new(),
            json!({"origin":"test"}),
        )
        .unwrap();
        let edit:ContentEdit=serde_json::from_value(json!({"expectedRevision":1,"operations":[
            {"op":"createStyle","label":"Arctic Current","localKey":"a","definitions":{},"foundationOrder":[]},
            {"op":"createStyle","label":"Vermilion Press","localKey":"b","definitions":{},"foundationOrder":[]}
        ]})).unwrap();
        let (first, changes) = draft.content.edited(1, &edit, None).unwrap();
        let a = changes.created_ids["a"].clone();
        let b = changes.created_ids["b"].clone();
        let edit:ContentEdit=serde_json::from_value(json!({"expectedRevision":2,"operations":[{"op":"updateExample","html":"<h1>Shared</h1>"}]})).unwrap();
        let (second, _) = first.edited(2, &edit, None).unwrap();
        assert!(draft.commit_turn(1, second.clone(), 2).unwrap());
        assert_eq!(draft.history.entries.len(), 1);
        assert_eq!(draft.history.cursor, 1);
        assert_eq!(draft.revision, 3);
        assert_eq!(
            draft.changed_styles(),
            [a.clone(), b.clone()]
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
        );
        draft.reverse(3, false).unwrap();
        assert_eq!(draft.content, WorkspaceContent::default());
        assert_eq!(draft.revision, 4);
        assert!(draft.reverse(3, true).is_err());
        assert_eq!(draft.history.cursor, 0);
        draft.reverse(4, true).unwrap();
        assert_eq!(draft.content, second);
        assert_eq!(draft.revision, 5);
        let versions = BTreeMap::from([(a.clone(), 1), (b.clone(), 1)]);
        draft.acknowledge_save(versions.clone()).unwrap();
        assert_eq!(draft.published_versions, versions);
        assert!(draft.changed_styles().is_empty());
        assert_eq!(draft.history.cursor, 0);
        assert!(draft.history.entries.is_empty());
        let revision = draft.revision;
        assert!(!draft
            .commit_turn(revision, draft.content.clone(), revision)
            .unwrap());
        assert_eq!(draft.revision, revision);
        let mut candidate = draft.content.clone();
        candidate.example_html.clear();
        draft.commit_turn(revision, candidate, revision).unwrap();
        assert!(draft.changed_styles().is_empty());
        let baseline = draft.baseline.clone();
        draft.discard().unwrap();
        assert_eq!(draft.content, baseline);
        assert!(draft.history.entries.is_empty());
        assert_eq!(draft.published_versions, versions);
        let encoded = serde_json::to_value(&draft).unwrap();
        let decoded: WorkspaceDraft = serde_json::from_value(encoded.clone()).unwrap();
        decoded.validate().unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), encoded);
        let revision = draft.revision;
        let mut candidate = draft.content.clone();
        candidate.styles.get_mut(&a).unwrap().description = "Changed".into();
        draft.commit_turn(revision, candidate, revision).unwrap();
        assert_eq!(draft.changed_styles(), vec![a]);
        let before = draft.content.clone();
        draft.history.entries[0].change.before.digest = "forged".into();
        assert!(draft.reverse(draft.revision, false).is_err());
        assert_eq!(draft.content, before);
        assert_eq!(draft.history.cursor, 1);
    }
}
