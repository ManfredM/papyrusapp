//! REQ-PAP-278 / DET-PAP-273: explicit, non-creating companion profile access.
use super::*;

impl IdentityRegistry {
    /// The opaque cross-identity arrival token (REQ-PAP-140): it changes when
    /// a non-active profile receives a document, and says nothing else.
    pub fn arrival_token(&self) -> String {
        self.arrival_token
            .lock()
            .expect("arrival token lock poisoned")
            .clone()
    }

    pub(crate) async fn companion_profile(
        &self,
        fingerprint: &str,
    ) -> Result<(PathBuf, tokio::sync::OwnedRwLockReadGuard<()>), IdentitiesError> {
        let guard = self.gate.clone().read_owned().await;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let exists = self
            .index
            .lock()
            .expect("index lock poisoned")
            .profiles
            .iter()
            .any(|p| p.fingerprint == fingerprint);
        let path = if exists {
            profile_dir(&self.data_dir, &fingerprint)
        } else {
            self.retired_profile_path(&fingerprint)?
        };
        Ok((path, guard))
    }

    pub(crate) fn companion_root(&self) -> PathBuf {
        self.data_dir.join("companion")
    }

    pub(crate) fn companion_local_only(&self) -> bool {
        self.transport != Transport::Network
    }

    pub(crate) async fn companion_gate(&self) -> tokio::sync::OwnedRwLockReadGuard<()> {
        self.gate.clone().read_owned().await
    }

    /// DET-PAP-445 (issue #1739): resolve the single write store and reader
    /// entries handle for `fingerprint`. Returns `Ok(None)` for a retired
    /// identity, `Err` for an invalid or unknown identity.
    pub(crate) fn companion_write_target(
        &self,
        fingerprint: &str,
    ) -> Result<Option<CompanionWriteTarget>, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        let (is_live, is_retired) = {
            let index = self.index.lock().expect("index lock poisoned");
            let live = index
                .profiles
                .iter()
                .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established);
            let retiring = index
                .profiles
                .iter()
                .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Retiring);
            let retired = index.retired.iter().any(|p| p.fingerprint == fingerprint);
            (live, retiring || retired)
        };
        if is_retired {
            return Ok(None);
        }
        if !is_live {
            return Err(IdentitiesError::NotFound(fingerprint));
        }
        let root = profile_dir(&self.data_dir, &fingerprint);
        let current = self.current();
        if current.fingerprint == fingerprint {
            return Ok(Some((
                root,
                current.store.clone(),
                current.reader_entries.clone(),
            )));
        }
        if !root.is_dir() {
            return Err(IdentitiesError::NotFound(fingerprint));
        }
        let mut targets = self
            .companion_write_targets
            .lock()
            .expect("companion write targets lock poisoned");
        if let Some(pair) = targets.get(&root) {
            return Ok(Some((root, pair.0.clone(), pair.1.clone())));
        }
        let store = Arc::new(crate::store::DocumentStore::new(
            root.join("documents"),
            fingerprint,
        )?);
        let reader_entries = Arc::new(crate::reader_entries::ReaderEntries::new(&root));
        targets.insert(root.clone(), (store.clone(), reader_entries.clone()));
        Ok(Some((root, store, reader_entries)))
    }

    /// Opaque per-document entry token (DET-PAP-445). Changes only when a
    /// companion entry write stores at least one operation.
    pub fn entry_token(&self, identity: &str, document_id: &str) -> String {
        use sha2::{Digest, Sha256};
        let count = self
            .entry_tokens
            .lock()
            .expect("entry tokens lock poisoned")
            .get(&(identity.to_string(), document_id.to_string()))
            .copied()
            .unwrap_or(0);
        let mut hasher = Sha256::new();
        hasher.update(self.entry_token_nonce.as_bytes());
        hasher.update(b"/");
        hasher.update(identity.as_bytes());
        hasher.update(b"/");
        hasher.update(document_id.as_bytes());
        hasher.update(format!("/{count}").as_bytes());
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    pub(crate) fn bump_entry_token(&self, identity: &str, document_id: &str) {
        let mut tokens = self
            .entry_tokens
            .lock()
            .expect("entry tokens lock poisoned");
        let counter = tokens
            .entry((identity.to_string(), document_id.to_string()))
            .or_insert(0);
        *counter = counter.saturating_add(1);
    }

    pub(crate) fn set_document_changed_hook(&self, hook: DocumentChangedHook) {
        *self
            .document_changed_hook
            .write()
            .expect("document changed hook lock poisoned") = Some(hook);
    }

    pub(crate) fn set_companion_authoring(
        &self,
        host: Arc<dyn crate::conversation_live::CompanionAuthoringHost>,
    ) {
        *self
            .companion_authoring
            .write()
            .expect("companion authoring lock poisoned") = Some(host);
    }

    pub fn companion_authoring(
        &self,
    ) -> Option<Arc<dyn crate::conversation_live::CompanionAuthoringHost>> {
        self.companion_authoring
            .read()
            .expect("companion authoring lock poisoned")
            .clone()
    }

    /// DET-PAP-472 (issue #1740): resolve an identity-explicit `DocumentOwner`
    /// for companion conversation operations without switching the computer's
    /// selected identity. Shares `store` and `reader_entries` with
    /// `companion_write_targets` so per-document locks never split.
    pub(crate) async fn companion_document_owner(
        &self,
        fingerprint: &str,
        document_id: &str,
    ) -> Result<Option<Arc<document_owner::DocumentOwner>>, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        if !crate::store::valid_id(document_id) {
            return Err(IdentitiesError::Invalid("invalid document id".into()));
        }
        let (is_live, is_retired) = {
            let index = self.index.lock().expect("index lock poisoned");
            let live = index
                .profiles
                .iter()
                .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established);
            let retiring = index
                .profiles
                .iter()
                .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Retiring);
            let retired = index.retired.iter().any(|p| p.fingerprint == fingerprint);
            (live, retiring || retired)
        };
        if is_retired {
            return Ok(None);
        }
        if !is_live {
            return Err(IdentitiesError::NotFound(fingerprint));
        }
        let root = profile_dir(&self.data_dir, &fingerprint);
        if !root
            .join("documents")
            .join(document_id)
            .join("meta.json")
            .is_file()
        {
            return Err(IdentitiesError::NotFound(document_id.into()));
        }
        let current = self.current();
        if current.fingerprint == fingerprint {
            return Ok(Some(self.occupy(current, document_id)));
        }
        let _resolution = self.resolution.read().await;
        let mut runtimes = self.document_runtimes.lock().await;
        let runtime = if let Some(runtime) = runtimes.get(&fingerprint) {
            let mut targets = self
                .companion_write_targets
                .lock()
                .expect("companion write targets lock poisoned");
            targets
                .entry(root.clone())
                .or_insert_with(|| (runtime.store.clone(), runtime.reader_entries.clone()));
            runtime.clone()
        } else {
            let derived_dir = self.derived_dir(&fingerprint);
            let built = runtime::build_runtime(
                &root,
                derived_dir.as_deref(),
                &fingerprint,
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
                    .insert(
                        root.clone(),
                        (built.store.clone(), built.reader_entries.clone()),
                    );
                built
            };
            runtimes.insert(fingerprint, runtime.clone());
            runtime
        };
        Ok(Some(self.occupy(runtime, document_id)))
    }

    pub(crate) fn notify_document_changed(
        &self,
        runtime: Arc<IdentityRuntime>,
        document_id: &str,
        body: &str,
    ) {
        if let Some(hook) = self
            .document_changed_hook
            .read()
            .expect("document changed hook lock poisoned")
            .as_ref()
            .cloned()
        {
            hook(runtime, document_id, body);
        }
    }

    pub fn publish_document_event(
        &self,
        identity: &str,
        source: &str,
        document_id: &str,
        kind: crate::document_events::DocumentEventKind,
        sha256: Option<String>,
        modified: Option<String>,
    ) {
        self.document_events
            .publish(crate::document_events::DocumentEvent {
                identity: identity.to_string(),
                source: source.to_string(),
                document_id: document_id.to_string(),
                kind,
                sha256,
                modified,
                entry_token: Some(self.entry_token(identity, document_id)),
                conversation_token: Some(self.live_conversations.token(identity, document_id)),
            });
    }
}
