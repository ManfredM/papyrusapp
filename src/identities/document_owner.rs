//! Document operations retain their owner independently of selection (DET-PAP-060).
use super::*;

pub struct DocumentOwner {
    pub runtime: Arc<IdentityRuntime>,
    pub document_id: String,
    _activity: Arc<()>,
}

impl IdentityRegistry {
    /// REQ-PAP-090: resolve an explicit document, without selecting its profile.
    pub async fn document_owner(&self, id: &str) -> Result<Arc<DocumentOwner>, IdentitiesError> {
        if !crate::store::valid_id(id) {
            return Err(IdentitiesError::Invalid("invalid document id".into()));
        }
        // Issue #1050: a brief lookup; selection waits for it, never refuses.
        let _resolution = self.resolution.read().await;
        let owners: Vec<_> = self
            .list()
            .into_iter()
            .filter(|profile| {
                profile.state == ProfileState::Established
                    && profile_dir(&self.data_dir, &profile.fingerprint)
                        .join("documents")
                        .join(id)
                        .exists()
            })
            .collect();
        let owner = match owners.as_slice() {
            [owner] => owner,
            [] => return Err(IdentitiesError::NotFound(id.into())),
            _ => {
                return Err(IdentitiesError::Conflict(
                    "document has ambiguous ownership".into(),
                ))
            }
        };
        let mut runtimes = self.document_runtimes.lock().await;
        let runtime = match runtimes.get(&owner.fingerprint) {
            Some(runtime) => runtime.clone(),
            None => {
                // Opening an inactive document must never bind transport or select it.
                let root = profile_dir(&self.data_dir, &owner.fingerprint);
                let derived_dir = self.derived_dir(&owner.fingerprint);
                let built = build_runtime(
                    &root,
                    derived_dir.as_deref(),
                    &owner.fingerprint,
                    Transport::Disabled,
                    None,
                    None,
                    false,
                    None,
                )
                .await?;
                let existing_target = self
                    .companion_write_targets
                    .lock()
                    .expect("companion write targets lock poisoned")
                    .get(&root)
                    .cloned();
                let runtime = if let Some((store, reader_entries)) = existing_target {
                    let mut cloned = (*built).clone();
                    cloned.store = store;
                    cloned.reader_entries = reader_entries;
                    Arc::new(cloned)
                } else {
                    self.companion_write_targets
                        .lock()
                        .expect("companion write targets lock poisoned")
                        .insert(root, (built.store.clone(), built.reader_entries.clone()));
                    built
                };
                runtimes.insert(owner.fingerprint.clone(), runtime.clone());
                runtime
            }
        };
        Ok(self.occupy(runtime, id))
    }

    /// REQ-PAP-034: a package that is already gone has no directory to name
    /// its owner. Permanent deletion still uses the selected identity so
    /// leftover share, export, folder, and provider cleanup can finish.
    /// A package that still exists keeps the owner `document_owner` found.
    pub async fn document_delete_owner(
        &self,
        id: &str,
    ) -> Result<Arc<DocumentOwner>, IdentitiesError> {
        match self.document_owner(id).await {
            Ok(owner) => Ok(owner),
            Err(IdentitiesError::NotFound(_)) => Ok(self.occupy(self.current(), id)),
            Err(other) => Err(other),
        }
    }

    pub(super) fn occupy(&self, runtime: Arc<IdentityRuntime>, id: &str) -> Arc<DocumentOwner> {
        let mut activity = self.document_activity.lock().expect("document activity");
        let token = activity
            .get(&runtime.fingerprint)
            .and_then(std::sync::Weak::upgrade)
            .unwrap_or_else(|| Arc::new(()));
        activity.insert(runtime.fingerprint.clone(), Arc::downgrade(&token));
        Arc::new(DocumentOwner {
            runtime,
            document_id: id.into(),
            _activity: token,
        })
    }

    pub(super) fn ensure_no_document_work(&self, fingerprint: &str) -> Result<(), IdentitiesError> {
        if self
            .document_activity
            .lock()
            .expect("document activity")
            .get(fingerprint)
            .is_some_and(|token| token.strong_count() != 0)
        {
            return Err(IdentitiesError::Busy(
                "a document owned by this identity is still in use".into(),
            ));
        }
        Ok(())
    }

    /// Transport may change on selection; document services and pending decisions do not.
    pub(super) async fn preserve_document_services(
        &self,
        fresh: Arc<IdentityRuntime>,
    ) -> Arc<IdentityRuntime> {
        let mut runtimes = self.document_runtimes.lock().await;
        let mut runtime = (*fresh).clone();
        if let Some(previous) = runtimes.get(&runtime.fingerprint) {
            runtime.store = previous.store.clone();
            runtime.folders = previous.folders.clone();
            runtime.document_search = previous.document_search.clone();
            runtime.sources = previous.sources.clone();
            runtime.ledger = previous.ledger.clone();
            runtime.authors = previous.authors.clone();
            runtime.reviews = previous.reviews.clone();
            runtime.shares = previous.shares.clone();
            runtime.exports = previous.exports.clone();
            runtime.deliveries = previous.deliveries.clone();
            runtime.library_conversation = previous.library_conversation.clone();
            runtime.style_workspaces = previous.style_workspaces.clone();
        } else if let Some(existing_sw) = self
            .profile_style_workspaces
            .lock()
            .expect("profile style workspaces lock poisoned")
            .remove(&runtime.fingerprint)
        {
            runtime.style_workspaces = existing_sw;
        }
        let runtime = Arc::new(runtime);
        runtimes.insert(runtime.fingerprint.clone(), runtime.clone());
        runtime
    }
}
