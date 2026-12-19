//! Profile-scoped identity runtime and operation-guard contracts.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use crate::authors::AuthorStore;
use crate::ledger::identity::NodeIdentity;
use crate::ledger::Ledger;
use crate::local_sources::LocalSourceStore;
use crate::p2p::P2pNode;
use crate::reviews::ReviewStore;
use crate::store::DocumentStore;
use crate::style_workspace::StyleWorkspaceStore;

use super::lifecycle::hex;
use super::{
    delivery_supervisor, load_or_adopt, profile_dir, IdentitiesError, IdentityRegistry,
    ProfileRecord, ProfileState, ProfileView,
};

/// How a profile's transport endpoint is bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Production networking.
    Network,
    /// Deterministic local-only endpoint for transport tests.
    LocalOnly,
    /// No endpoint; inactive document access and isolated tests.
    Disabled,
}

/// The complete scoped runtime of the active profile: one immutable snapshot
/// per operation (DD-053). Every handle roots inside this profile's directory.
#[derive(Clone)]
pub struct IdentityRuntime {
    pub fingerprint: String,
    pub identity: Arc<NodeIdentity>,
    pub store: Arc<DocumentStore>,
    /// Identity-local document-library organization (SYS-PAP-096).
    pub folders: Arc<crate::library_folders::FolderIndex>,
    /// Disposable persistent lexical index (SYS-PAP-172).
    pub document_search: Arc<crate::search::DocumentSearchService>,
    pub library_preparation: Arc<crate::library_preparation::LibraryPreparation>,
    pub library_thumbnails: Arc<crate::library_thumbnails::LibraryThumbnails>,
    pub sources: Arc<LocalSourceStore>,
    pub ledger: Arc<Ledger>,
    pub authors: Arc<AuthorStore>,
    pub p2p: Option<Arc<P2pNode>>,
    pub reviews: Arc<ReviewStore>,
    /// Device-local outbound share history (SYS-PAP-063).
    pub shares: Arc<crate::shares::ShareStore>,
    /// Device-local maintained folder exports (SYS-PAP-067).
    pub exports: Arc<crate::exports::ExportStore>,
    /// Outgoing delivery queue (SYS-PAP-133).
    pub deliveries: Arc<crate::deliveries::DeliveryStore>,
    /// What this identity entered into received documents (REQ-PAP-382).
    pub reader_entries: Arc<crate::reader_entries::ReaderEntries>,
    /// Fill-and-return drops owned by this identity (REQ-PAP-453).
    pub drops: Arc<crate::drops::DropStore>,
    /// Peer AI API key leases owned or borrowed by this identity (REQ-PAP-463).
    pub key_leases: Arc<crate::key_leases::KeyLeaseStore>,
    /// This profile's directory root — the one folder that is the identity.
    pub profile_dir: PathBuf,
    /// Identity-local style workspace journal (SYS-PAP-181/185).
    pub style_workspaces: Arc<StyleWorkspaceStore>,
    pub library_conversation: Arc<crate::library_conversation::LibraryConversationStore>,
    /// Live conversation turns, for server-confirmed Stop (issue #1048).
    pub turn_stops: Arc<crate::turn_stop::TurnStops>,
}

/// An identity-sensitive operation's context. Holding it blocks selection,
/// creation, restore, and retirement until the operation settles.
pub struct SensitiveIdentity {
    pub(super) runtime: Arc<IdentityRuntime>,
    pub(super) _guard: tokio::sync::OwnedRwLockReadGuard<()>,
}

impl std::ops::Deref for SensitiveIdentity {
    type Target = IdentityRuntime;

    fn deref(&self) -> &IdentityRuntime {
        &self.runtime
    }
}

impl SensitiveIdentity {
    pub fn runtime(&self) -> Arc<IdentityRuntime> {
        self.runtime.clone()
    }
}

/// An opaque random token; regenerating it is the entire content of the
/// cross-identity arrival signal (REQ-PAP-140).
pub(super) fn random_token() -> Result<String, IdentitiesError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| IdentitiesError::Io(io::Error::other(error.to_string())))?;
    Ok(hex(&bytes))
}

/// The per-endpoint arrival hook (DET-PAP-113): when this profile receives
/// while it is not the active one, regenerate the opaque arrival token. The
/// hook captures no registry handle and never names the profile.
pub(super) fn arrival_hook(
    fingerprint: &str,
    transport_active: &Arc<RwLock<String>>,
    arrival_token: &Arc<Mutex<String>>,
) -> crate::p2p::ArrivalNotify {
    let fingerprint = fingerprint.to_string();
    let transport_active = transport_active.clone();
    let arrival_token = arrival_token.clone();
    Arc::new(move || {
        let active = transport_active
            .read()
            .expect("transport-active lock poisoned")
            .clone();
        if active != fingerprint {
            if let Ok(token) = random_token() {
                *arrival_token.lock().expect("arrival token lock poisoned") = token;
            }
        }
    })
}

impl IdentityRegistry {
    /// Load (validating), adopt legacy single-identity state, or initialize a
    /// fresh first profile — then build the active profile's runtime and bind
    /// every opted-in live profile's inbound endpoint beside it (DET-PAP-113).
    pub async fn start(data_dir: &Path, transport: Transport) -> Result<Self, IdentitiesError> {
        Self::start_internal(data_dir, None, transport).await
    }

    /// Start a packaged application with disposable search state outside the
    /// protected document library (REQ-PAP-346 / DET-PAP-341).
    pub async fn start_with_derived_root(
        data_dir: &Path,
        derived_root: &Path,
        transport: Transport,
    ) -> Result<Self, IdentitiesError> {
        Self::start_internal(data_dir, Some(derived_root.to_path_buf()), transport).await
    }

    async fn start_internal(
        data_dir: &Path,
        derived_root: Option<PathBuf>,
        transport: Transport,
    ) -> Result<Self, IdentitiesError> {
        let index = load_or_adopt(data_dir)?;
        super::copy::recover_copy_staging(data_dir, &index.profiles)?;
        let active = index
            .profiles
            .iter()
            .find(|profile| profile.fingerprint == index.active_fingerprint)
            .cloned()
            .ok_or_else(|| {
                IdentitiesError::Corrupt("the active fingerprint has no profile".into())
            })?;
        let transport_active = Arc::new(RwLock::new(active.fingerprint.clone()));
        let arrival_token = Arc::new(Mutex::new(random_token()?));
        let active_derived = derived_root
            .as_ref()
            .map(|root| root.join(&active.fingerprint));
        let runtime = build_runtime(
            &profile_dir(data_dir, &active.fingerprint),
            active_derived.as_deref(),
            &active.fingerprint,
            transport,
            None,
            Some(arrival_hook(
                &active.fingerprint,
                &transport_active,
                &arrival_token,
            )),
            active.accept_requests,
            None,
        )
        .await?;
        let bus = crate::document_events::DocumentEventBus::shared();
        let registry = Self {
            tool_settings: crate::tool_controls::ToolSettingsStore::open(data_dir),
            ui_preferences: crate::ui_preferences::UiPreferenceStore::open(data_dir),
            custom_themes: crate::custom_themes::CustomThemeStore::open(data_dir),
            ambient: Default::default(),
            companion: tokio::sync::OnceCell::new(),
            data_dir: data_dir.to_path_buf(),
            derived_root,
            transport,
            gate: Arc::new(tokio::sync::RwLock::new(())),
            resolution: Arc::new(tokio::sync::RwLock::new(())),
            current: RwLock::new(runtime.clone()),
            index: Mutex::new(index),
            verified_backups: Mutex::new(HashMap::new()),
            endpoints: Mutex::new(HashMap::new()),
            bind_failures: Mutex::new(HashMap::new()),
            transport_active,
            arrival_token,
            outgoing: delivery_supervisor::Outgoing::new(),
            copy_lock: Mutex::new(()),
            move_progress: Mutex::new(HashMap::new()),
            document_runtimes: tokio::sync::Mutex::new(HashMap::from([(
                active.fingerprint.clone(),
                runtime.clone(),
            )])),
            document_activity: Mutex::new(HashMap::new()),
            companion_write_targets: Mutex::new(HashMap::new()),
            profile_style_workspaces: Mutex::new(HashMap::new()),
            entry_token_nonce: random_token()?,
            entry_tokens: Mutex::new(HashMap::new()),
            document_changed_hook: RwLock::new(None),
            document_events: bus.clone(),
            live_conversations: Arc::new(
                crate::conversation_live::LiveConversationTracker::with_events(
                    random_token()?,
                    bus,
                ),
            ),
            companion_authoring: RwLock::new(None),
        };
        if let Some(p2p) = runtime.p2p.clone() {
            registry
                .endpoints
                .lock()
                .expect("endpoints lock poisoned")
                .insert(active.fingerprint.clone(), p2p);
        }
        // Bind every opted-in, live, non-active profile. A single profile's
        // bind failure is recorded and skipped — it never prevents another
        // profile, in particular the active one, from serving (DET-PAP-113).
        let background: Vec<ProfileRecord> = {
            let index = registry.index.lock().expect("index lock poisoned");
            index
                .profiles
                .iter()
                .filter(|profile| {
                    profile.background_reception
                        && profile.state == ProfileState::Established
                        && profile.fingerprint != index.active_fingerprint
                })
                .cloned()
                .collect()
        };
        for profile in background {
            if let Err(error) = registry.bind_background(&profile.fingerprint).await {
                registry
                    .bind_failures
                    .lock()
                    .expect("bind-failure lock poisoned")
                    .insert(profile.fingerprint.clone(), error.to_string());
            }
        }
        let _ = registry.reconcile_delivery_binds().await;
        // REQ-PAP-392 / DET-PAP-392 (issue #1488): an interrupted move to
        // another identity finishes before the library is served. A failure
        // leaves its journal pending for the next start or a retry.
        if let Err(error) = registry.recover_moves().await {
            eprintln!("papyrus: an interrupted move could not be finished yet: {error}");
        }
        Ok(registry)
    }

    pub(super) fn derived_dir(&self, fingerprint: &str) -> Option<PathBuf> {
        self.derived_root
            .as_ref()
            .map(|root| root.join(fingerprint))
    }

    pub(super) fn remove_derived_later(&self, fingerprint: &str) {
        self.remove_derived_later_with_nonce(fingerprint, || {
            random_token().map_err(|error| io::Error::other(error.to_string()))
        });
    }

    // REQ-PAP-173 / DET-PAP-158: the caller still owns the identity mutation
    // guard. Detach only an immutable quarantine name; a restored owner may
    // immediately reuse the canonical fingerprint path.
    pub(super) fn remove_derived_later_with_nonce(
        &self,
        fingerprint: &str,
        nonce: impl FnOnce() -> io::Result<String>,
    ) {
        let Some(path) = self.derived_dir(fingerprint) else {
            return;
        };
        let quarantine = match quarantine_derived_cache(&path, fingerprint, nonce) {
            Ok(Some(quarantine)) => quarantine,
            Ok(None) => return,
            Err(_) => {
                // Cache disposal remains best effort after the durable identity
                // decision. Never queue a deletion against the reusable path.
                eprintln!("Retired search cache quarantine could not be created");
                return;
            }
        };
        #[cfg(test)]
        let probe = crate::search::profile_probe(&profile_dir(&self.data_dir, fingerprint));
        #[cfg(test)]
        probe("external-cleanup-queued");
        std::thread::spawn(move || {
            #[cfg(test)]
            probe("external-cleanup");
            let result = std::fs::remove_dir_all(quarantine);
            if result.is_err() {
                eprintln!("Retired search cache quarantine cleanup could not finish");
                #[cfg(test)]
                probe("external-cleanup-error");
            }
            #[cfg(test)]
            probe("external-cleanup-finished");
        });
    }
}

fn quarantine_derived_cache(
    path: &Path,
    fingerprint: &str,
    nonce: impl FnOnce() -> io::Result<String>,
) -> io::Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("cache has no parent"))?;
    let quarantine = parent.join(format!(".retired-search-cache-{fingerprint}-{}", nonce()?));
    // Reserve the nonce exclusively before rename; never replace an older
    // generation's quarantine. There is no retry of a reusable cache path.
    std::fs::create_dir(&quarantine)?;
    if let Err(error) = std::fs::rename(path, &quarantine) {
        let _ = std::fs::remove_dir(&quarantine);
        return Err(error);
    }
    Ok(Some(quarantine))
}

/// Build the complete scoped runtime for one profile, rooted entirely at its
/// profile directory. An already-bound endpoint for this profile is reused —
/// the supervised instance, not a rebind (DET-PAP-113); otherwise the
/// endpoint binds fresh with the supplied arrival hook.
// The parameters describe independent profile, transport, reuse and service
// authority boundaries; keeping them explicit prevents accidental coupling.
#[allow(clippy::too_many_arguments)]
pub(super) async fn build_runtime(
    profile_dir: &Path,
    derived_dir: Option<&Path>,
    fingerprint: &str,
    transport: Transport,
    reuse: Option<Arc<P2pNode>>,
    notify: Option<crate::p2p::ArrivalNotify>,
    accept_requests: bool,
    services: Option<Arc<IdentityRuntime>>,
) -> Result<Arc<IdentityRuntime>, IdentitiesError> {
    let factory = crate::search::admit_factory(profile_dir).map_err(IdentitiesError::Corrupt)?;
    build_runtime_admitted(
        profile_dir,
        derived_dir,
        fingerprint,
        transport,
        reuse,
        notify,
        accept_requests,
        services,
        factory,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn build_runtime_admitted(
    profile_dir: &Path,
    derived_dir: Option<&Path>,
    fingerprint: &str,
    transport: Transport,
    reuse: Option<Arc<P2pNode>>,
    notify: Option<crate::p2p::ArrivalNotify>,
    accept_requests: bool,
    services: Option<Arc<IdentityRuntime>>,
    factory: crate::search::SearchFactory,
) -> Result<Arc<IdentityRuntime>, IdentitiesError> {
    // REQ-PAP-173 / DET-PAP-295: admission precedes every writing constructor,
    // including key generation on a stale captured profile path.
    let identity = NodeIdentity::load_or_generate(&profile_dir.join("node.key"))?;
    if identity.fingerprint() != fingerprint {
        return Err(IdentitiesError::Corrupt(format!(
            "{} holds a key for a different fingerprint",
            profile_dir.display()
        )));
    }
    let identity = Arc::new(identity);
    let (p2p, reviews) = if let Some(node) = reuse {
        let reviews = Arc::new(node.reviews().clone());
        (Some(node), reviews)
    } else {
        match transport {
            Transport::Network | Transport::LocalOnly => {
                let node = P2pNode::bind_runtime(
                    &identity,
                    profile_dir,
                    notify,
                    transport == Transport::LocalOnly,
                )
                .await
                .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?;
                node.set_accept_requests(accept_requests);
                let reviews = Arc::new(node.reviews().clone());
                (Some(Arc::new(node)), reviews)
            }
            Transport::Disabled => {
                let reviews = ReviewStore::new(profile_dir)
                    .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?;
                (None, Arc::new(reviews))
            }
        }
    };
    // REQ-PAP-346 / DET-PAP-341: reuse before constructing stores. Building
    // then discarding services starts a full background search rebuild anyway.
    if let Some(previous) = services {
        let mut runtime = (*previous).clone();
        runtime.identity = identity;
        runtime.p2p = p2p;
        if transport != Transport::Disabled {
            runtime.library_thumbnails.start().await;
        }
        return Ok(Arc::new(runtime));
    }
    let documents_dir = profile_dir.join("documents");
    let store = DocumentStore::new(documents_dir.clone(), fingerprint.to_string())
        .map_err(IdentitiesError::Io)?;
    let folders = crate::library_folders::FolderIndex::new(profile_dir)
        .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?;
    let store = Arc::new(store);
    let folders = Arc::new(folders);
    let document_search = match derived_dir {
        Some(derived_dir) => crate::search::DocumentSearchService::open_at(
            profile_dir,
            derived_dir,
            fingerprint.to_string(),
            store.clone(),
            folders.clone(),
        ),
        None => crate::search::DocumentSearchService::open(
            profile_dir,
            fingerprint.to_string(),
            store.clone(),
            folders.clone(),
        ),
    };
    document_search.schedule_rebuild();
    let library_preparation = crate::library_preparation::LibraryPreparation::open_owned(
        profile_dir.to_path_buf(),
        derived_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| profile_dir.join("derived")),
        fingerprint.to_string(),
        store.clone(),
        folders.clone(),
        &factory,
    );
    let library_thumbnails = crate::library_thumbnails::LibraryThumbnails::open(
        profile_dir.to_path_buf(),
        derived_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| profile_dir.join("derived")),
        fingerprint.into(),
        store.clone(),
    );
    if transport != Transport::Disabled {
        library_thumbnails.start().await;
    }
    let ledger = Arc::new(Ledger::for_identity(
        profile_dir.join("ledger.jsonl"),
        identity.clone(),
    ));
    let sources = LocalSourceStore::new(documents_dir)
        .with_ledger(ledger.clone())
        .with_folders(folders.clone());
    let authors = AuthorStore::new(profile_dir);
    Ok(Arc::new(IdentityRuntime {
        fingerprint: fingerprint.to_string(),
        identity,
        store,
        folders,
        document_search,
        library_preparation,
        library_thumbnails,
        sources: Arc::new(sources),
        ledger,
        authors: Arc::new(authors),
        p2p,
        reviews,
        shares: Arc::new(crate::shares::ShareStore::new(profile_dir)),
        exports: Arc::new(crate::exports::ExportStore::new(profile_dir)),
        deliveries: Arc::new(crate::deliveries::DeliveryStore::new(profile_dir)),
        reader_entries: Arc::new(crate::reader_entries::ReaderEntries::new(profile_dir)),
        drops: Arc::new(crate::drops::DropStore::open(profile_dir)),
        key_leases: Arc::new(crate::key_leases::KeyLeaseStore::open(profile_dir)),
        profile_dir: profile_dir.to_path_buf(),
        style_workspaces: Arc::new(
            StyleWorkspaceStore::new(profile_dir)
                .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?,
        ),
        library_conversation: Arc::new(crate::library_conversation::LibraryConversationStore::new(
            profile_dir,
            fingerprint,
        )),
        turn_stops: crate::turn_stop::TurnStops::new(),
    }))
}

type LibraryMetadataTarget = (
    ProfileView,
    Arc<DocumentStore>,
    Arc<crate::library_folders::FolderIndex>,
    Arc<crate::library_preparation::LibraryPreparation>,
);

impl IdentityRegistry {
    // REQ-PAP-173/355 / DET-PAP-158: capture the original epoch under the
    // existing index -> owner order, before releasing the profile decision.
    fn captured_library_profiles(&self) -> Vec<(ProfileView, crate::search::ProfileAuthority)> {
        let index = self.index.lock().expect("index lock poisoned");
        let failures = self
            .bind_failures
            .lock()
            .expect("bind-failure lock poisoned");
        index
            .profiles
            .iter()
            .filter(|p| p.state == ProfileState::Established)
            .map(|p| {
                let profile = ProfileView {
                    fingerprint: p.fingerprint.clone(),
                    display_name: p.display_name.clone(),
                    state: p.state.clone(),
                    active: p.fingerprint == index.active_fingerprint,
                    background_reception: p.background_reception,
                    accept_requests: p.accept_requests,
                    bind_error: failures.get(&p.fingerprint).cloned(),
                };
                let authority = crate::search::ProfileAuthority::capture(&profile_dir(
                    &self.data_dir,
                    &p.fingerprint,
                ));
                (profile, authority)
            })
            .collect()
    }
    /// REQ-PAP-359 / DET-PAP-352: metadata browsing does not select a profile,
    /// bind transport, start preparation or read document bodies.
    pub(crate) fn library_metadata_targets(
        &self,
        owner: &Arc<IdentityRuntime>,
        all: bool,
    ) -> Result<Vec<LibraryMetadataTarget>, IdentitiesError> {
        self.captured_library_profiles()
            .into_iter()
            .filter(|(profile, _)| {
                profile.state == super::ProfileState::Established
                    && (all || profile.fingerprint == owner.fingerprint)
            })
            .map(|(mut profile, authority)| {
                #[cfg(test)]
                authority.observe("library-metadata-snapshot");
                let factory = authority.admit().map_err(IdentitiesError::Corrupt)?;
                #[cfg(test)]
                authority.observe("library-metadata-admitted");
                profile.active = profile.fingerprint == owner.fingerprint;
                if profile.active {
                    if !owner.library_preparation.same_epoch(&authority) {
                        return Err(IdentitiesError::Corrupt("Library owner changed".into()));
                    }
                    return Ok((
                        profile,
                        owner.store.clone(),
                        owner.folders.clone(),
                        owner.library_preparation.clone(),
                    ));
                }
                let dir = profile_dir(&self.data_dir, &profile.fingerprint);
                let store = Arc::new(
                    DocumentStore::new(dir.join("documents"), profile.fingerprint.clone())
                        .map_err(IdentitiesError::Io)?,
                );
                let folders = Arc::new(
                    crate::library_folders::FolderIndex::new(&dir)
                        .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?,
                );
                let preparation = crate::library_preparation::LibraryPreparation::open_owned(
                    dir.clone(),
                    self.derived_dir(&profile.fingerprint)
                        .unwrap_or_else(|| dir.join("derived")),
                    profile.fingerprint.clone(),
                    store.clone(),
                    folders.clone(),
                    &factory,
                );
                Ok((profile, store, folders, preparation))
            })
            .collect()
    }

    pub(crate) async fn resume_library_preparation(
        &self,
        models: Arc<crate::model_registry::ModelRegistry>,
    ) {
        for (profile, authority) in self.captured_library_profiles() {
            let dir = profile_dir(&self.data_dir, &profile.fingerprint);
            #[cfg(test)]
            authority.observe("preparation-resume-snapshot");
            let mut runtimes = self.document_runtimes.lock().await;
            let Ok(factory) = authority.admit() else {
                continue;
            };
            if runtimes
                .get(&profile.fingerprint)
                .is_some_and(|runtime| !runtime.library_preparation.same_epoch(&authority))
            {
                runtimes.remove(&profile.fingerprint);
            }
            let runtime = if let Some(runtime) = runtimes.get(&profile.fingerprint) {
                runtime.clone()
            } else {
                let derived = self.derived_dir(&profile.fingerprint);
                match build_runtime_admitted(
                    &dir,
                    derived.as_deref(),
                    &profile.fingerprint,
                    Transport::Disabled,
                    None,
                    None,
                    false,
                    None,
                    factory.child(),
                )
                .await
                {
                    Ok(runtime) => {
                        runtimes.insert(profile.fingerprint.clone(), runtime.clone());
                        runtime
                    }
                    Err(error) => {
                        eprintln!("Cannot resume library preparation: {error}");
                        continue;
                    }
                }
            };
            runtime
                .library_preparation
                .start_owned(models.clone(), &factory);
            runtime.library_thumbnails.start().await;
        }
    }
    /// An explicit profile lifecycle operation owns this admission; foreign reads do not.
    pub(super) async fn start_profile_thumbnails(&self, fingerprint: &str) {
        let dir = profile_dir(&self.data_dir, fingerprint);
        let authority = crate::search::ProfileAuthority::capture(&dir);
        let mut runtimes = self.document_runtimes.lock().await;
        let Ok(factory) = authority.admit() else {
            return;
        };
        if runtimes
            .get(fingerprint)
            .is_some_and(|runtime| !runtime.library_preparation.same_epoch(&authority))
        {
            runtimes.remove(fingerprint);
        }
        let runtime = if let Some(runtime) = runtimes.get(fingerprint) {
            runtime.clone()
        } else {
            let dir = profile_dir(&self.data_dir, fingerprint);
            let derived = self.derived_dir(fingerprint);
            match build_runtime_admitted(
                &dir,
                derived.as_deref(),
                fingerprint,
                Transport::Disabled,
                None,
                None,
                false,
                None,
                factory.child(),
            )
            .await
            {
                Ok(runtime) => {
                    runtimes.insert(fingerprint.into(), runtime.clone());
                    runtime
                }
                Err(error) => {
                    eprintln!("Cannot start profile thumbnails: {error}");
                    return;
                }
            }
        };
        runtime.library_thumbnails.start().await;
    }
    pub(super) async fn close_profile_search(
        &self,
        fingerprint: &str,
    ) -> crate::search::SearchClose {
        let service = self
            .document_runtimes
            .lock()
            .await
            .get(fingerprint)
            .map(|runtime| runtime.document_search.clone());
        crate::search::SearchClose::for_profile(&profile_dir(&self.data_dir, fingerprint), service)
    }
    pub(super) async fn stop_profile_thumbnails(
        &self,
        fingerprint: &str,
    ) -> Option<Arc<crate::library_thumbnails::LibraryThumbnails>> {
        let service = self
            .document_runtimes
            .lock()
            .await
            .get(fingerprint)
            .map(|runtime| runtime.library_thumbnails.clone());
        if let Some(service) = &service {
            service.stop().await;
        }
        service
    }
    /// Searchable non-retired identities without binding transport or changing
    /// the active profile (DD-167). Non-active services warm-open on demand.
    pub fn search_targets(
        &self,
    ) -> Result<Vec<(ProfileView, Arc<crate::search::DocumentSearchService>)>, IdentitiesError>
    {
        let current = self.current();
        self.list()
            .into_iter()
            .map(|profile| {
                if profile.fingerprint == current.fingerprint {
                    return Ok((profile, current.document_search.clone()));
                }
                let service = self.foreign_search_target(&profile)?;
                Ok((profile, service))
            })
            .collect()
    }
    pub(super) fn foreign_search_target(
        &self,
        profile: &ProfileView,
    ) -> Result<Arc<crate::search::DocumentSearchService>, IdentitiesError> {
        let dir = profile_dir(&self.data_dir, &profile.fingerprint);
        let _factory = crate::search::admit_factory(&dir).map_err(IdentitiesError::Corrupt)?;
        let store = Arc::new(
            DocumentStore::new(dir.join("documents"), profile.fingerprint.clone())
                .map_err(IdentitiesError::Io)?,
        );
        let folders = Arc::new(
            crate::library_folders::FolderIndex::new(&dir)
                .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?,
        );
        let derived_dir = self.derived_dir(&profile.fingerprint);
        let service = match derived_dir.as_deref() {
            Some(derived_dir) => crate::search::DocumentSearchService::open_at(
                &dir,
                derived_dir,
                profile.fingerprint.clone(),
                store,
                folders,
            ),
            None => crate::search::DocumentSearchService::open(
                &dir,
                profile.fingerprint.clone(),
                store,
                folders,
            ),
        };
        service.schedule_rebuild();
        Ok(service)
    }
}

impl IdentityRegistry {
    /// One immutable snapshot of the active profile's scoped runtime.
    pub fn current(&self) -> Arc<IdentityRuntime> {
        self.current.read().expect("registry lock poisoned").clone()
    }

    /// Snapshot for an identity-sensitive operation; selection and other
    /// profile mutations are rejected while this is alive.
    pub async fn sensitive(&self) -> SensitiveIdentity {
        let guard = self.gate.clone().read_owned().await;
        SensitiveIdentity {
            runtime: self.current(),
            _guard: guard,
        }
    }
}
