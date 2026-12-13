//! Canonical workspace initialization. Pre-canonical development data is unsupported.
use super::*;
use crate::style_workspace::content::WorkspaceContent;
use serde_json::Value;
impl StyleWorkspaceStore {
    #[cfg(test)]
    pub(crate) fn open_content(
        &self,
        catalogue: &DesignCatalog,
        request: String,
    ) -> Result<Envelope<Value>, StyleWorkspaceError> {
        self.open_content_with_default(catalogue, request, None)
    }

    pub(crate) fn open_content_with_default(
        &self,
        catalogue: &DesignCatalog,
        request: String,
        default_choice: Option<&crate::model_selection::ModelChoice>,
    ) -> Result<Envelope<Value>, StyleWorkspaceError> {
        let _guard = self.lock.lock().expect("workspace admission");
        let snapshot = self.open_content_unlocked(catalogue, default_choice)?;
        Ok(Envelope::ok(
            Some(request),
            snapshot.workspace.revision,
            Self::project_content(&snapshot)?,
        ))
    }

    pub(super) fn open_content_unlocked(
        &self,
        catalogue: &DesignCatalog,
        default_choice: Option<&crate::model_selection::ModelChoice>,
    ) -> Result<Snapshot, StyleWorkspaceError> {
        if let Some(snapshot) = self.load_active_raw()? {
            let snapshot = self.reconcile_publication(snapshot)?;
            let snapshot = self.admit_initial_shipment(snapshot, catalogue)?;
            return self.reconcile_shipment(snapshot, catalogue);
        }
        let mut snapshot = self.create_empty_with_default(default_choice)?;
        let example = DEFAULT_SAMPLE_HTML
            .split_once("<body>\n")
            .and_then(|(_, body)| body.strip_suffix("</body>\n</html>\n"))
            .ok_or_else(|| {
                StyleWorkspaceError::Corrupt("built-in sample lacks its body boundary".into())
            })?
            .to_owned();
        let (content, provenance, _versions) =
            crate::style_workspace::builtins::counterparts(catalogue, example.clone())?;
        let baseline = WorkspaceContent {
            example_html: content.example_html.clone(),
            ..WorkspaceContent::default()
        };
        snapshot.draft = Some(draft::WorkspaceDraft::new(
            content,
            baseline,
            0,
            BTreeMap::new(),
            provenance,
        )?);
        let snapshot = self.admit_initial_shipment(snapshot, catalogue)?;
        Ok(snapshot)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn catalogue() -> DesignCatalog {
        DesignCatalog::load(Path::new("designs")).unwrap()
    }
    #[test]
    fn ut_pap_592_canonical_admission_once_and_discard() {
        // CONFORMANCE: REQ-PAP-332 / UT-PAP-592
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: first admission leaves shipped styles dirty or unsaved,
        // reopening allocates new IDs/versions, or Discard removes the shipment.
        let dir = tempfile::tempdir().unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let opened = store.open_content(&catalogue(), "open".into()).unwrap();
        assert!(opened.ok);
        assert_eq!(opened.request_id.as_deref(), Some("open"));
        assert!(opened.error.is_none());
        assert!(opened.changes.is_empty());
        assert!(opened.diagnostics.is_empty());
        let data = opened.data.as_ref().unwrap();
        let w = data["id"].as_str().unwrap();
        let original = store.require(w).unwrap();
        let draft = original.draft.as_ref().unwrap();
        assert_eq!(draft.content.styles.len(), 7);
        assert_eq!(draft.content.elements.len(), 11);
        assert!(draft.changed_styles().is_empty());
        assert_eq!(draft.baseline, draft.content);
        assert_eq!(draft.published_versions.len(), 7);
        for (id, style) in &draft.content.styles {
            assert_eq!(
                draft.published_versions[id],
                if style.label == "Arctic Current" {
                    4
                } else {
                    3
                }
            );
        }
        assert!(draft.history.entries.is_empty());
        assert_eq!(store.catalogue_revision().unwrap(), 1);
        let reopened = StyleWorkspaceStore::new(dir.path()).unwrap();
        let replay = reopened.open_content(&catalogue(), "open".into()).unwrap();
        assert_eq!(
            serde_json::to_value(replay).unwrap(),
            serde_json::to_value(opened.clone()).unwrap()
        );
        let fresh = reopened
            .open_content(&catalogue(), "reopen".into())
            .unwrap();
        assert_eq!(fresh.data, opened.data);
        assert_eq!(reopened.require(w).unwrap().sequence, original.sequence);
        reopened
            .change_content_history(w, "discard".into(), draft.revision, "discard")
            .unwrap();
        let retained = reopened
            .open_content(&catalogue(), "after-discard".into())
            .unwrap()
            .data
            .unwrap();
        assert_eq!(retained["content"], data["content"]);
        assert_eq!(retained["publishedVersions"], data["publishedVersions"]);
        assert_eq!(reopened.catalogue_revision().unwrap(), 1);
    }

    #[test]
    fn ut_pap_585_saved_unaltered_shipment_updates_once() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: admission republishes every style, creates multiple
        // generations on retry, or leaves the saved counterpart masking old CSS.
        let dir = tempfile::tempdir().unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let current = catalogue();
        let opened = store.open_content(&current, "open".into()).unwrap();
        let workspace = opened.data.as_ref().unwrap()["id"].as_str().unwrap();
        let saved = store.require(workspace).unwrap().draft.unwrap();
        let plain = saved
            .content
            .styles
            .iter()
            .find(|(_, style)| style.label == "Nordic Paper")
            .map(|(id, _)| id.clone())
            .unwrap();
        let initial_versions = saved.published_versions.clone();
        assert_eq!(initial_versions[&plain], 3);
        let revised = current.revised_shipment_for_test(
            "plain",
            "Shipped Plain revision 2",
            "\n/* shipped plain revision 2 */",
        );
        store
            .open_content(&revised, "upgrade".into())
            .expect("shipment update");
        let upgraded = store.require(workspace).unwrap().draft.unwrap();
        assert_eq!(
            upgraded.content.styles[&plain].description,
            "Shipped Plain revision 2"
        );
        assert_eq!(upgraded.baseline, upgraded.content);
        assert!(upgraded.history.entries.is_empty());
        assert_eq!(upgraded.published_versions[&plain], 4);
        assert!(initial_versions.iter().all(|(id, version)| {
            upgraded.published_versions[id] == version + u32::from(id == &plain)
        }));
        assert_eq!(store.catalogue_revision().unwrap(), 2);
        store
            .open_content(&revised, "retry".into())
            .expect("idempotent reopen");
        let retry = store.require(workspace).unwrap().draft.unwrap();
        assert_eq!(retry.published_versions, upgraded.published_versions);
        assert_eq!(store.catalogue_revision().unwrap(), 2);
    }

    #[test]
    fn ut_pap_585_installed_customized_profile_preserves_authored_bytes() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: an installed upgrade overwrites a customized draft or
        // saved baseline, changes its version, or republishes on cold reopen.
        let dir = tempfile::tempdir().unwrap();
        let store = StyleWorkspaceStore::new(dir.path()).unwrap();
        let current = catalogue();
        let opened = store
            .open_content(&current, "open".into())
            .unwrap()
            .data
            .unwrap();
        let workspace = opened["id"].as_str().unwrap();
        let original = store.require(workspace).unwrap().draft.unwrap();
        let editorial = original
            .content
            .styles
            .iter()
            .find(|(_, style)| style.label == "Vermilion Press")
            .unwrap()
            .0
            .clone();
        let plain = original
            .content
            .styles
            .iter()
            .find(|(_, style)| style.label == "Nordic Paper")
            .unwrap()
            .0
            .clone();
        store
            .rename_content_style(
                workspace,
                "customize".into(),
                original.revision,
                editorial.clone(),
                "My press".into(),
            )
            .unwrap();
        let before = store.require(workspace).unwrap().draft.unwrap();
        let authored = serde_json::to_vec(&before.content.source(&editorial).unwrap()).unwrap();
        let saved = serde_json::to_vec(&before.baseline.source(&editorial).unwrap()).unwrap();
        let revised = current
            .revised_shipment_for_test("plain", "New shipped paper", "\n/* upgraded paper */")
            .revised_shipment_for_test("editorial", "New shipped press", "\n/* upgraded press */");
        store.open_content(&revised, "upgrade".into()).unwrap();
        let after = store.require(workspace).unwrap().draft.unwrap();
        assert_eq!(
            serde_json::to_vec(&after.content.source(&editorial).unwrap()).unwrap(),
            authored,
            "every authored source byte survives"
        );
        assert_eq!(
            serde_json::to_vec(&after.baseline.source(&editorial).unwrap()).unwrap(),
            saved,
            "every saved source byte survives"
        );
        assert_eq!(
            after.published_versions[&editorial],
            before.published_versions[&editorial]
        );
        assert_eq!(
            after.published_versions[&plain],
            before.published_versions[&plain] + 1
        );
        for (id, version) in &before.published_versions {
            assert_eq!(
                after.published_versions[id],
                version + u32::from(id == &plain),
                "only eligible saved style advances"
            );
        }
        assert_eq!(
            after.content.styles.keys().collect::<Vec<_>>(),
            before.content.styles.keys().collect::<Vec<_>>(),
            "identity preservation"
        );
        assert_eq!(store.catalogue_revision().unwrap(), 2);
        let snapshot = store.require(workspace).unwrap();
        let reopened = StyleWorkspaceStore::new(dir.path()).unwrap();
        reopened
            .open_content(&revised, "cold-reopen".into())
            .unwrap();
        assert_eq!(
            serde_json::to_value(reopened.require(workspace).unwrap()).unwrap(),
            serde_json::to_value(snapshot).unwrap(),
            "cold relaunch changes no persisted workspace field"
        );
        assert_eq!(reopened.catalogue_revision().unwrap(), 2);
    }

    #[test]
    fn ut_pap_585_initial_shipment_publication_recovers() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: an interrupted first-use pointer switch exposes dirty,
        // partially versioned styles or consumes another version on relaunch.
        for phase in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            let store = StyleWorkspaceStore::new(dir.path()).unwrap();
            store
                .publication_fault
                .store(phase, std::sync::atomic::Ordering::SeqCst);
            assert!(store
                .open_content(&catalogue(), "interrupted".into())
                .is_err());

            let reopened = StyleWorkspaceStore::new(dir.path()).unwrap();
            let recovered = reopened
                .open_content(&catalogue(), "recover".into())
                .unwrap();
            let workspace = recovered.data.as_ref().unwrap()["id"].as_str().unwrap();
            let draft = reopened.require(workspace).unwrap().draft.unwrap();
            assert_eq!(draft.content, draft.baseline);
            assert!(draft.changed_styles().is_empty());
            assert!(draft.history.entries.is_empty());
            assert_eq!(draft.published_versions.len(), 7);
            assert_eq!(reopened.catalogue_revision().unwrap(), 1);

            let retry = reopened.open_content(&catalogue(), "retry".into()).unwrap();
            assert_eq!(retry.data, recovered.data);
            assert_eq!(reopened.catalogue_revision().unwrap(), 1);
        }
    }
}
