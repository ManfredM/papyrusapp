//! Multi-identity profile collection (SYS-PAP-042, DD-053, DET-PAP-060).
//!
//! Every identity profile lives beneath one directory root,
//! `identities/profiles/<full-fingerprint>/`, which owns the profile's key
//! material and all authoritative identity-scoped state: document store,
//! ledger, peers, inbox, reviews, publications (inside the document packages),
//! and known authors. Copying that folder captures the whole identity
//! (REQ-PAP-090); disposable device-local search projections live separately.
//!
//! A versioned owner-only `identities/index.json` names every profile plus the
//! single active fingerprint. Selection, creation, restore, and retirement
//! take the write side of one operation gate; identity-sensitive requests
//! (signing, publication, introductions, sends) hold the read side, so a
//! switch can never interleave with them and no request can observe a new key
//! with old scoped state.
//!
//! Inbound transport is supervised across the collection (DET-PAP-113): the
//! bound endpoint set is exactly the active profile plus every live profile
//! whose `background_reception` preference is on, reconciled — never rebuilt —
//! on selection, preference toggles, and lifecycle changes. An opted-out,
//! non-active profile is offline exactly as if Papyrus were not running.
//! Outbound authenticated transport remains the active profile's alone.
mod backup;
mod companion;
pub(crate) mod copy;
mod delivery_supervisor;
mod document_owner;
pub use document_owner::DocumentOwner;
pub mod first_open;
mod lifecycle;
mod move_documents;
mod profiles;
mod runtime;
use crate::ledger::identity::{self, NodeIdentity};
use crate::p2p::P2pNode;
pub use backup::{BackupExport, RetireEvidence};
pub use copy::{CopyDisposition, CopyDocumentResult, CopyError};
use lifecycle::*;
pub use lifecycle::{
    restore_profile_offline, sweep_replaced_folder_pages, sweep_replaced_folder_pages_in_steps,
    REPLACED_PAGE_STEP,
};
pub use move_documents::{
    MoveDisposition, MoveError, MovePreview, MoveProgress, MoveRefusal, MoveRequest, MoveResult,
    MoveSubject, MoveSubjectKind, NotCarried,
};
pub use profiles::{IdentitiesError, ProfileRecord, ProfileState, ProfileView, RetiredRecord};
use runtime::{arrival_hook, build_runtime};
pub use runtime::{IdentityRuntime, SensitiveIdentity, Transport};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const INDEX_VERSION: u8 = 1;
const INDEX_FILE: &str = "index.json";
const ADOPTION_JOURNAL: &str = "adoption.json";
const IDENTITIES_DIR: &str = "identities";
const PROFILES_DIR: &str = "profiles";
const RETIRED_DIR: &str = "retired";
/// The API's stable deletion token. One literal rather than nine, so the
/// server validates without learning the catalogs; the word the *reader*
/// types is catalog copy in their own language (DD-124).
const DELETE_CONFIRMATION: &str = "DELETE";
/// Device-local display names are bounded, not authoritative (REQ-PAP-090).
const MAX_NAME_CHARS: usize = 64;
/// A retirement backup verification is "fresh" for this long (DET-PAP-060).
const BACKUP_VERIFICATION_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Exact confirmation for retirement (DET-PAP-060).
const RETIRE_CONFIRMATION: &str = "UNDERSTOOD";
/// Exact separate continuity-loss acknowledgement (DET-PAP-060).
const CONTINUITY_LOSS: &str = "LOSE CONTINUITY";

/// The identity-scoped artifacts a legacy single-identity data directory may
/// hold at its root; adoption moves exactly these into the first profile.
const LEGACY_ITEMS: [&str; 14] = [
    "node.key",
    "node.key.next",
    "identity.json",
    "ledger.jsonl",
    "ledger.jsonl.d",
    "ledger.jsonl.selected",
    "peers.json",
    "shares.json",
    "exports.json",
    "authors.json",
    "inbox",
    "reviews",
    "documents",
    "derived",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IdentityIndex {
    version: u8,
    active_fingerprint: String,
    profiles: Vec<ProfileRecord>,
    /// Identities set aside by retirement (REQ-PAP-173). They are not profiles:
    /// they cannot be selected, are not counted, and bind no transport. The
    /// device-local name is kept here because retirement removes the profile
    /// entry that held it, and a confirmation that can only show a fingerprint
    /// is one the user cannot answer correctly (DD-124).
    #[serde(default)]
    retired: Vec<RetiredRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AdoptionJournal {
    version: u8,
    fingerprint: String,
}

pub struct IdentityRegistry {
    pub(crate) tool_settings: crate::tool_controls::ToolSettingsStore,
    pub(crate) ui_preferences: crate::ui_preferences::UiPreferenceStore,
    pub(crate) custom_themes: crate::custom_themes::CustomThemeStore,
    /// REQ-PAP-363 (issue #1092): live ambient listening sessions.
    pub(crate) ambient: crate::ambient::registry::AmbientSessions,
    pub(crate) companion: tokio::sync::OnceCell<Arc<papyrus_companion::Server>>,
    data_dir: PathBuf,
    /// Device-local disposable search state, keyed by identity fingerprint.
    derived_root: Option<PathBuf>,
    transport: Transport,
    /// Write side: create/restore/select/retire. Read side: every
    /// identity-sensitive operation (DET-PAP-060).
    gate: Arc<tokio::sync::RwLock<()>>,
    /// Issue #1050: brief document-owner lookups. Mutations wait for it; only
    /// identity-sensitive operations on `gate` make a mutation refuse.
    resolution: Arc<tokio::sync::RwLock<()>>,
    current: RwLock<Arc<IdentityRuntime>>,
    index: Mutex<IdentityIndex>,
    /// fingerprint → (backup digest, verified-at) for the retirement gate.
    verified_backups: Mutex<HashMap<String, (String, Instant)>>,
    /// fingerprint → bound inbound endpoint. Exactly the active profile plus
    /// every opted-in live profile; mutated only under the operation gate
    /// (DET-PAP-113).
    endpoints: Mutex<HashMap<String, Arc<P2pNode>>>,
    /// fingerprint → most recent bind failure, isolated per profile.
    bind_failures: Mutex<HashMap<String, String>>,
    /// The fingerprint arrival hooks compare against; kept in step with the
    /// committed active selection so a background arrival knows it is one.
    transport_active: Arc<RwLock<String>>,
    /// Opaque token regenerated on each cross-identity arrival (REQ-PAP-140).
    /// Deliberately carries no fingerprint, no title, no author, no count.
    arrival_token: Arc<Mutex<String>>,
    outgoing: delivery_supervisor::Outgoing,
    /// Cross-profile copy intents and promotions are serialized so journal
    /// reconciliation and signed-root deduplication remain one transaction.
    copy_lock: Mutex<()>,
    /// Issue #1562 / REQ-PAP-392: operation id → progress of a running move.
    move_progress: Mutex<HashMap<String, move_documents::MoveProgress>>,
    document_runtimes: tokio::sync::Mutex<HashMap<String, Arc<IdentityRuntime>>>,
    document_activity: Mutex<HashMap<String, std::sync::Weak<()>>>,
    /// Issue #1739 / DET-PAP-445: one write store and reader-entries handle
    /// per non-selected live profile root, so concurrent companion writes share
    /// the same per-document guard.
    companion_write_targets: Mutex<HashMap<PathBuf, CompanionWriteTargetHandles>>,
    /// Issue #2326 / DET-PAP-396: one style-workspace store per inspected
    /// non-selected live profile root, reused on selection so active and
    /// inactive default-style operations share the same in-process store.
    profile_style_workspaces:
        Mutex<HashMap<String, Arc<crate::style_workspace::StyleWorkspaceStore>>>,
    entry_token_nonce: String,
    entry_tokens: Mutex<HashMap<(String, String), u64>>,
    document_changed_hook: RwLock<Option<DocumentChangedHook>>,
    /// Issue #1959: central push notification bus for desktop + companion subscribers.
    pub document_events: Arc<crate::document_events::DocumentEventBus>,
    /// Issue #1740 / DET-PAP-472: server-owned live conversation tracker and host hook.
    pub live_conversations: Arc<crate::conversation_live::LiveConversationTracker>,
    companion_authoring: RwLock<Option<Arc<dyn crate::conversation_live::CompanionAuthoringHost>>>,
}

pub(crate) type CompanionWriteTargetHandles = (
    Arc<crate::store::DocumentStore>,
    Arc<crate::reader_entries::ReaderEntries>,
);

pub(crate) type CompanionWriteTarget = (
    PathBuf,
    Arc<crate::store::DocumentStore>,
    Arc<crate::reader_entries::ReaderEntries>,
);

pub(crate) type DocumentChangedHook = Arc<dyn Fn(Arc<IdentityRuntime>, &str, &str) + Send + Sync>;

impl IdentityRegistry {
    /// Active speech recognition model persisted in global preferences.
    pub fn selected_speech_model(&self) -> crate::speech::SpeechModelKind {
        crate::speech::selected_model(&self.ui_preferences)
    }

    /// Bind one non-active profile's inbound endpoint from its own key and
    /// insert it into the supervised set. `Transport::Disabled` binds nothing.
    async fn bind_background(&self, fingerprint: &str) -> Result<(), IdentitiesError> {
        if self.transport == Transport::Disabled {
            return Ok(());
        }
        if self
            .endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .contains_key(fingerprint)
        {
            return Ok(());
        }
        let dir = profile_dir(&self.data_dir, fingerprint);
        let identity = NodeIdentity::load_established(&dir.join("node.key"))?;
        if identity.fingerprint() != fingerprint {
            return Err(IdentitiesError::Corrupt(format!(
                "{} holds a key for a different fingerprint",
                dir.display()
            )));
        }
        let notify = arrival_hook(fingerprint, &self.transport_active, &self.arrival_token);
        let node = match self.transport {
            Transport::Network => P2pNode::bind_notified(&identity, &dir, notify).await,
            Transport::LocalOnly => P2pNode::bind_local_notified(&identity, &dir, notify).await,
            Transport::Disabled => unreachable!("checked above"),
        }
        .map_err(|error| IdentitiesError::Corrupt(error.to_string()))?;
        // A freshly bound endpoint adopts the stored preference rather than
        // its own default, so a profile that had opened the door keeps it open
        // across a bind and one that never did stays shut.
        node.set_accept_requests(self.stored_accept_requests(fingerprint));
        self.endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .insert(fingerprint.to_string(), Arc::new(node));
        self.bind_failures
            .lock()
            .expect("bind-failure lock poisoned")
            .remove(fingerprint);
        Ok(())
    }

    /// Shut down and drop one profile's supervised endpoint, if bound.
    async fn unbind(&self, fingerprint: &str) {
        let node = self
            .endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .remove(fingerprint);
        if let Some(node) = node {
            node.begin_shutdown();
        }
    }

    /// The supervised endpoint bound for one profile, if any (DET-PAP-113).
    pub fn bound_endpoint(&self, fingerprint: &str) -> Option<Arc<P2pNode>> {
        self.endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .get(fingerprint)
            .cloned()
    }

    /// Close every supervised inbound endpoint within one bounded window
    /// (DET-PAP-107 × DET-PAP-113): on graceful shutdown each connected peer
    /// of each bound profile — active or opted in — observes an orderly QUIC
    /// close, and a stuck transfer cannot postpone the shutdown.
    pub async fn drain_transports(&self, window: Duration) {
        if let Some(companion) = self.companion.get() {
            companion.close().await;
        }
        let nodes: Vec<Arc<P2pNode>> = self
            .endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .values()
            .cloned()
            .collect();
        let _ = tokio::time::timeout(window, async {
            for node in nodes {
                node.shutdown().await;
            }
        })
        .await;
    }

    /// Every fingerprint with a bound inbound endpoint, sorted.
    pub fn bound_fingerprints(&self) -> Vec<String> {
        let mut bound: Vec<String> = self
            .endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .keys()
            .cloned()
            .collect();
        bound.sort();
        bound
    }

    pub fn set_ui_preference(&self, key: &str, value: Option<String>) -> Result<(), String> {
        self.ui_preferences.set(key, value)
    }

    /// Non-secret list of every profile plus which one is active.
    pub fn list(&self) -> Vec<ProfileView> {
        let index = self.index.lock().expect("index lock poisoned");
        let failures = self
            .bind_failures
            .lock()
            .expect("bind-failure lock poisoned");
        index
            .profiles
            .iter()
            .map(|p| ProfileView {
                fingerprint: p.fingerprint.clone(),
                display_name: p.display_name.clone(),
                state: p.state.clone(),
                active: p.fingerprint == index.active_fingerprint,
                background_reception: p.background_reception,
                accept_requests: p.accept_requests,
                bind_error: failures.get(&p.fingerprint).cloned(),
            })
            .collect()
    }

    fn busy() -> IdentitiesError {
        IdentitiesError::Busy(
            "an identity-sensitive operation is running; try again when it finishes".into(),
        )
    }

    /// Synchronous mutations: refuse at once if anything holds either lock.
    fn mutation_guard(&self) -> Result<MutationGuard, IdentitiesError> {
        let resolution = self
            .resolution
            .clone()
            .try_write_owned()
            .map_err(|_| Self::busy())?;
        let gate = self
            .gate
            .clone()
            .try_write_owned()
            .map_err(|_| Self::busy())?;
        Ok(MutationGuard {
            _resolution: resolution,
            _gate: gate,
        })
    }

    /// REQ-PAP-090 / issue #1050: async mutations wait (no deadline) for brief
    /// document-owner lookups, then refuse only if an identity-sensitive
    /// operation holds the gate. Order: resolution, then gate; neither waits on
    /// the gate, so a sensitive operation resolving a document cannot deadlock.
    async fn waiting_mutation_guard(&self) -> Result<MutationGuard, IdentitiesError> {
        let resolution = self.resolution.clone().write_owned().await;
        let gate = self
            .gate
            .clone()
            .try_write_owned()
            .map_err(|_| Self::busy())?;
        Ok(MutationGuard {
            _resolution: resolution,
            _gate: gate,
        })
    }

    /// Create a brand-new identity profile. The active profile is unchanged.
    pub async fn create(&self, display_name: &str) -> Result<ProfileRecord, IdentitiesError> {
        let _guard = self.waiting_mutation_guard().await?;
        let name = validate_name(display_name)?;
        let staging = self.staging_dir()?;
        let result = (|| -> Result<ProfileRecord, IdentitiesError> {
            let identity = NodeIdentity::load_or_generate(&staging.join("node.key"))?;
            let fingerprint = identity.fingerprint();
            self.promote_staged_profile(&staging, &fingerprint, name)
        })();
        if result.is_err() {
            let _ = crate::library_fs::remove_dir_all(&staging);
        }
        if let Ok(profile) = &result {
            self.start_profile_thumbnails(&profile.fingerprint).await;
        }
        result
    }

    /// Restore one profile from its encrypted backup into this collection.
    pub async fn restore(
        &self,
        backup: &[u8],
        recovery_code: &str,
        display_name: &str,
    ) -> Result<ProfileRecord, IdentitiesError> {
        let _guard = self.waiting_mutation_guard().await?;
        let name = validate_name(display_name)?;
        let staging = self.staging_dir()?;
        let result = (|| -> Result<ProfileRecord, IdentitiesError> {
            let fingerprint = identity::restore_recovery(&staging, backup, recovery_code)?;
            self.promote_staged_profile(&staging, &fingerprint, name)
        })();
        if result.is_err() {
            let _ = crate::library_fs::remove_dir_all(&staging);
        }
        if let Ok(profile) = &result {
            self.start_profile_thumbnails(&profile.fingerprint).await;
        }
        result
    }

    /// Rename a profile's device-local label; index metadata only (DD-053).
    pub fn rename(&self, fingerprint: &str, display_name: &str) -> Result<(), IdentitiesError> {
        let _guard = self.mutation_guard()?;
        let name = validate_name(display_name)?;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let mut index = self.index.lock().expect("index lock poisoned");
        let mut next = index.clone();
        let entry = next
            .profiles
            .iter_mut()
            .find(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established)
            .ok_or_else(|| IdentitiesError::NotFound(fingerprint.clone()))?;
        entry.display_name = name;
        write_index(&self.data_dir, &next)?;
        *index = next;
        Ok(())
    }

    /// Make another profile active. Rejected while an identity-sensitive
    /// operation is running; atomic in the index; rebuilds every scoped store
    /// so the visible document space follows the identity (DET-PAP-060).
    /// Transport is reconciled, not rebuilt (DET-PAP-113): an already-bound
    /// incoming endpoint is reused, and the outgoing profile's endpoint is
    /// shut down only when its stay-reachable preference is off.
    pub async fn select(&self, fingerprint: &str) -> Result<Arc<IdentityRuntime>, IdentitiesError> {
        let _guard = self.waiting_mutation_guard().await?;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let next_index = {
            let index = self.index.lock().expect("index lock poisoned");
            if !index
                .profiles
                .iter()
                .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established)
            {
                return Err(IdentitiesError::NotFound(fingerprint.clone()));
            }
            if index.active_fingerprint == fingerprint {
                return Ok(self.current());
            }
            let mut next = index.clone();
            next.active_fingerprint = fingerprint.clone();
            next
        };
        // Build the replacement runtime completely before committing the
        // index: a failed build must leave the selection untouched. An
        // endpoint already bound for the incoming profile (opted in) is
        // reused — the same instance, not a rebind.
        let reuse = self.bound_endpoint(&fingerprint);
        let freshly_bound = reuse.is_none();
        let derived_dir = self.derived_dir(&fingerprint);
        let runtime = build_runtime(
            &profile_dir(&self.data_dir, &fingerprint),
            derived_dir.as_deref(),
            &fingerprint,
            self.transport,
            reuse,
            Some(arrival_hook(
                &fingerprint,
                &self.transport_active,
                &self.arrival_token,
            )),
            self.stored_accept_requests(&fingerprint),
            self.document_runtimes
                .lock()
                .await
                .get(&fingerprint)
                .cloned(),
        )
        .await?;
        if let Err(error) = write_index(&self.data_dir, &next_index) {
            if freshly_bound {
                if let Some(p2p) = runtime.p2p.clone() {
                    p2p.shutdown().await;
                }
            }
            return Err(error);
        }
        let runtime = self.preserve_document_services(runtime).await;
        self.companion_write_targets
            .lock()
            .expect("companion write targets lock poisoned")
            .remove(&profile_dir(&self.data_dir, &fingerprint));
        *self.index.lock().expect("index lock poisoned") = next_index.clone();
        let previous = {
            let mut current = self.current.write().expect("registry lock poisoned");
            std::mem::replace(&mut *current, runtime.clone())
        };
        *self
            .transport_active
            .write()
            .expect("transport-active lock poisoned") = fingerprint.clone();
        if let Some(p2p) = runtime.p2p.clone() {
            self.endpoints
                .lock()
                .expect("endpoints lock poisoned")
                .insert(fingerprint.clone(), p2p);
            self.bind_failures
                .lock()
                .expect("bind-failure lock poisoned")
                .remove(&fingerprint);
        }
        self.park_outgoing_identity(previous, &fingerprint).await;
        Ok(runtime)
    }

    /// Persist and apply one profile's stay-reachable preference
    /// (REQ-PAP-141): fingerprint-addressed, refused while an
    /// identity-sensitive operation holds the gate, atomic in the index, and
    /// effective promptly — enabling binds the endpoint, disabling a
    /// non-active profile shuts it down. A failed toggle restores both the
    /// stored preference and the endpoint state.
    pub async fn set_background_reception(
        &self,
        fingerprint: &str,
        enabled: bool,
    ) -> Result<ProfileRecord, IdentitiesError> {
        let _guard = self.waiting_mutation_guard().await?;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let (next_index, record, was_active) = {
            let index = self.index.lock().expect("index lock poisoned");
            let mut next = index.clone();
            let entry = next
                .profiles
                .iter_mut()
                .find(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established)
                .ok_or_else(|| IdentitiesError::NotFound(fingerprint.clone()))?;
            if entry.background_reception == enabled {
                return Ok(entry.clone());
            }
            entry.background_reception = enabled;
            let record = entry.clone();
            let was_active = index.active_fingerprint == fingerprint;
            (next, record, was_active)
        };
        if enabled {
            // Bind first, then persist: an endpoint that cannot bind must
            // leave the stored preference untouched and say so. The active
            // profile is already bound; only its preference changes.
            if !was_active {
                if let Err(error) = self.bind_background(&fingerprint).await {
                    self.bind_failures
                        .lock()
                        .expect("bind-failure lock poisoned")
                        .insert(fingerprint.clone(), error.to_string());
                    return Err(error);
                }
            }
            if let Err(error) = write_index(&self.data_dir, &next_index) {
                if !was_active {
                    self.unbind(&fingerprint).await;
                }
                return Err(error);
            }
        } else {
            // Persist first, then unbind: shutdown cannot fail, so the
            // stored preference and the endpoint set change together.
            write_index(&self.data_dir, &next_index)?;
            if !was_active && !self.profile_has_unsettled(&fingerprint) {
                self.unbind(&fingerprint).await;
            }
        }
        *self.index.lock().expect("index lock poisoned") = next_index;
        Ok(record)
    }

    /// Persist and apply one profile's ask-to-connect preference
    /// (REQ-PAP-146). Fingerprint-addressed, refused while an
    /// identity-sensitive operation holds the gate, atomic in the index, and
    /// effective without a restart because the bound endpoint reads the flag
    /// per connection.
    ///
    /// Unlike the stay-reachable switch this binds and unbinds nothing: it
    /// governs who may *ask* an already-reachable endpoint, never whether the
    /// endpoint exists. It also never touches granted consent — turning the
    /// door shut leaves everyone already let in exactly as they were.
    pub async fn set_accept_requests(
        &self,
        fingerprint: &str,
        enabled: bool,
    ) -> Result<ProfileRecord, IdentitiesError> {
        let _guard = self.waiting_mutation_guard().await?;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let (next_index, record) = {
            let index = self.index.lock().expect("index lock poisoned");
            let mut next = index.clone();
            let entry = next
                .profiles
                .iter_mut()
                .find(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established)
                .ok_or_else(|| IdentitiesError::NotFound(fingerprint.clone()))?;
            if entry.accept_requests == enabled {
                return Ok(entry.clone());
            }
            entry.accept_requests = enabled;
            let record = entry.clone();
            (next, record)
        };
        // Persist first: applying to a live endpoint cannot fail, so the
        // stored preference and the running state change together.
        write_index(&self.data_dir, &next_index)?;
        self.apply_accept_requests(&fingerprint, enabled);
        *self.index.lock().expect("index lock poisoned") = next_index;
        Ok(record)
    }

    /// Push a profile's stored preference onto its bound endpoint, if it has
    /// one. Called on every bind so a freshly bound endpoint never starts
    /// open by accident.
    fn apply_accept_requests(&self, fingerprint: &str, enabled: bool) {
        if let Some(node) = self
            .endpoints
            .lock()
            .expect("endpoints lock poisoned")
            .get(fingerprint)
        {
            node.set_accept_requests(enabled);
        }
    }

    fn stored_accept_requests(&self, fingerprint: &str) -> bool {
        self.index
            .lock()
            .expect("index lock poisoned")
            .profiles
            .iter()
            .any(|p| p.fingerprint == fingerprint && p.accept_requests)
    }

    /// Staged, recoverability-gated retirement. Never selects a successor:
    /// the active profile must be switched away from first, so the final
    /// remaining profile can never be retired (DET-PAP-060).
    pub async fn retire(
        &self,
        fingerprint: &str,
        confirmation: &str,
        evidence: RetireEvidence,
    ) -> Result<(), IdentitiesError> {
        self.retire_with_preflight(fingerprint, confirmation, evidence, |_| async { Ok(()) })
            .await
    }

    /// Runs a fallible external-state cleanup only after every retirement
    /// confirmation and recoverability gate is valid, but before the durable
    /// profile is marked retiring. A failed cleanup leaves identity state
    /// unchanged and available for a safe retry.
    pub async fn retire_with_preflight<F, Fut>(
        &self,
        fingerprint: &str,
        confirmation: &str,
        evidence: RetireEvidence,
        preflight: F,
    ) -> Result<(), IdentitiesError>
    where
        F: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = Result<(), IdentitiesError>>,
    {
        let _guard = self.waiting_mutation_guard().await?;
        let fingerprint = self.validate_retirement(fingerprint, confirmation, evidence)?;
        self.ensure_no_document_work(&fingerprint)?;
        preflight(fingerprint.clone()).await?;
        // REQ-PAP-173: close before the durable decision; a failed decision
        // still belongs to the live owner and its ticket can recover safely.
        let mut search_close = self.close_profile_search(&fingerprint).await;
        search_close
            .drain()
            .await
            .map_err(IdentitiesError::Corrupt)?;
        // Stage 1: durably mark the decision so an interruption resumes it.
        {
            let mut index = self.index.lock().expect("index lock poisoned");
            let mut next = index.clone();
            let entry = next
                .profiles
                .iter_mut()
                .find(|p| p.fingerprint == fingerprint)
                .expect("presence checked above");
            entry.state = ProfileState::Retiring;
            write_index(&self.data_dir, &next)?;
            *index = next;
        }
        // No await separates the durable decision from disarming recovery.
        search_close.keep_closed();
        // A retiring profile binds nothing: its endpoint is shut down as its
        // directory leaves `profiles/` (DET-PAP-113).
        self.unbind(&fingerprint).await;
        // Stage 2 + 3: move the profile root aside, then drop the entry and
        // record what was set aside. The name is read from the entry *before*
        // it goes, so the record holds the name the identity had at retirement
        // rather than whatever a later rename would have produced (DD-124).
        self.stop_profile_thumbnails(&fingerprint).await;
        #[cfg(test)]
        search_close.observe_root_surgery();
        let directory = complete_retirement(&self.data_dir, &fingerprint)?;
        {
            let mut index = self.index.lock().expect("index lock poisoned");
            let mut next = index.clone();
            let display_name = next
                .profiles
                .iter()
                .find(|p| p.fingerprint == fingerprint)
                .map(|p| p.display_name.clone())
                .filter(|name| !name.trim().is_empty());
            next.profiles.retain(|p| p.fingerprint != fingerprint);
            if let Some(directory) = directory {
                next.retired.push(RetiredRecord {
                    fingerprint: fingerprint.clone(),
                    display_name,
                    retired_at: crate::store::now_rfc3339(),
                    directory,
                });
            }
            write_index(&self.data_dir, &next)?;
            *index = next;
        }
        self.verified_backups
            .lock()
            .expect("verification lock poisoned")
            .remove(&fingerprint);
        self.bind_failures
            .lock()
            .expect("bind-failure lock poisoned")
            .remove(&fingerprint);
        self.document_runtimes.lock().await.remove(&fingerprint);
        self.profile_style_workspaces
            .lock()
            .expect("profile style workspaces lock poisoned")
            .remove(&fingerprint);
        self.companion_write_targets
            .lock()
            .expect("companion write targets lock poisoned")
            .remove(&profile_dir(&self.data_dir, &fingerprint));
        self.remove_derived_later(&fingerprint);
        Ok(())
    }

    /// Destroy an identity outright (REQ-PAP-173): key material, documents,
    /// ledger, inbox — the whole profile root — in one act. Refused for the
    /// identity in use and for the last remaining one, so the collection can
    /// never be emptied and the running context can never be destroyed under
    /// itself.
    pub async fn delete_identity(
        &self,
        fingerprint: &str,
        confirmation: &str,
    ) -> Result<(), IdentitiesError> {
        let _guard = self.waiting_mutation_guard().await?;
        let fingerprint = validate_fingerprint(fingerprint)?;
        if confirmation != DELETE_CONFIRMATION {
            return Err(IdentitiesError::Confirmation(format!(
                "enter exactly {DELETE_CONFIRMATION}"
            )));
        }
        {
            let index = self.index.lock().expect("index lock poisoned");
            if !index.profiles.iter().any(|p| p.fingerprint == fingerprint) {
                return Err(IdentitiesError::NotFound(fingerprint.clone()));
            }
            if index.profiles.len() <= 1 {
                return Err(IdentitiesError::Conflict(
                    "the last remaining identity cannot be deleted; create or restore a replacement first"
                        .into(),
                ));
            }
            if index.active_fingerprint == fingerprint {
                return Err(IdentitiesError::Conflict(
                    "this identity is in use; switch to another identity before deleting it".into(),
                ));
            }
        }
        self.ensure_no_document_work(&fingerprint)?;
        let mut search_close = self.close_profile_search(&fingerprint).await;
        search_close
            .drain()
            .await
            .map_err(IdentitiesError::Corrupt)?;
        self.unbind(&fingerprint).await;
        let thumbnails = self.stop_profile_thumbnails(&fingerprint).await;
        // The root goes before the entry: an interruption then leaves an entry
        // whose directory is gone, which can report its own absence, where the
        // reverse leaves an orphaned tree with nothing naming it.
        let root = profile_dir(&self.data_dir, &fingerprint);
        // Disarm abandoned-waiter recovery before root surgery, without await.
        search_close.keep_closed();
        #[cfg(test)]
        search_close.observe_root_surgery();
        match crate::library_fs::remove_dir_all(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                if root.is_dir() {
                    search_close.resume_live();
                    if let Some(thumbnails) = thumbnails {
                        thumbnails.resume().await;
                    }
                }
                return Err(IdentitiesError::Io(error));
            }
        }
        {
            let mut index = self.index.lock().expect("index lock poisoned");
            let mut next = index.clone();
            next.profiles.retain(|p| p.fingerprint != fingerprint);
            write_index(&self.data_dir, &next)?;
            *index = next;
        }
        self.verified_backups
            .lock()
            .expect("verification lock poisoned")
            .remove(&fingerprint);
        self.bind_failures
            .lock()
            .expect("bind-failure lock poisoned")
            .remove(&fingerprint);
        self.document_runtimes.lock().await.remove(&fingerprint);
        self.profile_style_workspaces
            .lock()
            .expect("profile style workspaces lock poisoned")
            .remove(&fingerprint);
        self.companion_write_targets
            .lock()
            .expect("companion write targets lock poisoned")
            .remove(&profile_dir(&self.data_dir, &fingerprint));
        self.remove_derived_later(&fingerprint);
        Ok(())
    }

    /// Issue #899 / DET-PAP-060: how many documents a live identity holds and
    /// the bytes they occupy on this Mac. Counted from the package directories
    /// and file sizes alone — no document is opened — so People can show it
    /// for any identity without selecting it or scanning content.
    pub fn document_footprint(
        &self,
        fingerprint: &str,
    ) -> Result<DocumentFootprint, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        {
            let index = self.index.lock().expect("index lock poisoned");
            if !index
                .profiles
                .iter()
                .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established)
            {
                return Err(IdentitiesError::NotFound(fingerprint));
            }
        }
        let documents = profile_dir(&self.data_dir, &fingerprint).join("documents");
        footprint_of(&documents).map_err(|error| IdentitiesError::Corrupt(error.to_string()))
    }

    /// Every identity set aside by retirement (REQ-PAP-173), newest first.
    pub fn list_retired(&self) -> Vec<RetiredRecord> {
        let index = self.index.lock().expect("index lock poisoned");
        let mut retired = index.retired.clone();
        retired.sort_by(|a, b| b.retired_at.cmp(&a.retired_at));
        retired
    }

    /// REQ-PAP-275: resolve only a recorded retired profile for pre-destruction
    /// provider cleanup, retaining the established identity-validation errors.
    pub fn retired_profile_path(&self, fingerprint: &str) -> Result<PathBuf, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        let index = self.index.lock().expect("index lock poisoned");
        let record = index
            .retired
            .iter()
            .find(|record| record.fingerprint == fingerprint)
            .ok_or_else(|| IdentitiesError::NotFound(fingerprint.clone()))?;
        let mut components = std::path::Path::new(&record.directory).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            return Err(IdentitiesError::Corrupt(
                "invalid retired profile directory".into(),
            ));
        }
        Ok(identities_dir(&self.data_dir)
            .join(RETIRED_DIR)
            .join(&record.directory))
    }

    /// Destroy a retired identity: its key material, its documents, its whole
    /// root, and the record naming it. The fingerprint is looked up in the
    /// retired records alone, so a live identity is not rejected by a check —
    /// it is simply absent from what is consulted (DD-124), which is what makes
    /// "a live identity can never be deleted here" structural.
    pub fn delete_retired(&self, fingerprint: &str) -> Result<(), IdentitiesError> {
        let _guard = self.mutation_guard()?;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let record = {
            let index = self.index.lock().expect("index lock poisoned");
            index
                .retired
                .iter()
                .find(|r| r.fingerprint == fingerprint)
                .cloned()
                .ok_or_else(|| IdentitiesError::NotFound(fingerprint.clone()))?
        };
        // Remove the tree first: an interruption then leaves a record whose
        // directory is gone, which lists an identity that can be reported and
        // cleared. The reverse leaves an orphaned tree with nothing naming it —
        // the state this work exists to remove.
        let root = identities_dir(&self.data_dir)
            .join(RETIRED_DIR)
            .join(&record.directory);
        match crate::library_fs::remove_dir_all(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(IdentitiesError::Io(error)),
        }
        let mut index = self.index.lock().expect("index lock poisoned");
        let mut next = index.clone();
        next.retired.retain(|r| r.fingerprint != fingerprint);
        write_index(&self.data_dir, &next)?;
        *index = next;
        Ok(())
    }

    fn require_established(&self, fingerprint: &str) -> Result<(), IdentitiesError> {
        let index = self.index.lock().expect("index lock poisoned");
        if index
            .profiles
            .iter()
            .any(|p| p.fingerprint == fingerprint && p.state == ProfileState::Established)
        {
            Ok(())
        } else {
            Err(IdentitiesError::NotFound(fingerprint.to_string()))
        }
    }

    /// Validate that `fingerprint` names an established profile and return its
    /// directory root without selecting or mutating it (DET-PAP-395).
    pub fn established_profile_dir(&self, fingerprint: &str) -> Result<PathBuf, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        self.require_established(&fingerprint)?;
        Ok(profile_dir(&self.data_dir, &fingerprint))
    }

    async fn resolve_style_workspace_store(
        &self,
        fingerprint: &str,
        dir: &Path,
        create_if_missing: bool,
    ) -> Result<Option<Arc<crate::style_workspace::StyleWorkspaceStore>>, IdentitiesError> {
        let current = self.current();
        if current.fingerprint == fingerprint {
            return Ok(Some(current.style_workspaces.clone()));
        }
        if let Some(runtime) = self
            .document_runtimes
            .lock()
            .await
            .get(fingerprint)
            .cloned()
        {
            return Ok(Some(runtime.style_workspaces.clone()));
        }
        if let Some(store) = self
            .profile_style_workspaces
            .lock()
            .expect("profile style workspaces lock poisoned")
            .get(fingerprint)
            .cloned()
        {
            return Ok(Some(store));
        }
        if !create_if_missing && !dir.join("style-workspaces").join("ACTIVE").exists() {
            return Ok(None);
        }
        let store = Arc::new(
            crate::style_workspace::StyleWorkspaceStore::new(dir)
                .map_err(map_style_workspace_error)?,
        );
        let mut cache = self
            .profile_style_workspaces
            .lock()
            .expect("profile style workspaces lock poisoned");
        let entry = cache
            .entry(fingerprint.to_owned())
            .or_insert_with(|| store.clone());
        Ok(Some(entry.clone()))
    }

    /// Read one established profile's saved styles and effective default style
    /// without mutating disk or selecting the profile (REQ-PAP-396 / DET-PAP-396).
    pub async fn default_style_view(
        &self,
        fingerprint: &str,
        shipped: &crate::designs::DesignCatalog,
    ) -> Result<crate::style_workspace::IdentityDefaultStyleView, IdentitiesError> {
        let _sensitive = self.sensitive().await;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let dir = self.established_profile_dir(&fingerprint)?;
        match self
            .resolve_style_workspace_store(&fingerprint, &dir, false)
            .await?
        {
            Some(store) => store
                .default_style_view(shipped)
                .map_err(map_style_workspace_error),
            None => Ok(crate::style_workspace::shipped_default_style_view(shipped)),
        }
    }

    /// Persist one established profile's default style without switching the
    /// active profile or writing on invalid uninitialized input (REQ-PAP-396).
    pub async fn set_default_style(
        &self,
        fingerprint: &str,
        shipped: &crate::designs::DesignCatalog,
        style_key: &str,
    ) -> Result<crate::style_workspace::IdentityDefaultStyleView, IdentitiesError> {
        let _sensitive = self.sensitive().await;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let dir = self.established_profile_dir(&fingerprint)?;
        let trimmed = style_key.trim();
        if trimmed.is_empty() {
            return Err(IdentitiesError::Invalid("style key is required".into()));
        }
        let store = if let Some(store) = self
            .resolve_style_workspace_store(&fingerprint, &dir, false)
            .await?
        {
            store
        } else {
            if !shipped.list().iter().any(|entry| entry.name == trimmed) {
                return Err(IdentitiesError::Invalid("unknown style".into()));
            }
            self.resolve_style_workspace_store(&fingerprint, &dir, true)
                .await?
                .expect("store created when requested")
        };
        store
            .set_default_style_by_key(shipped, trimmed)
            .map_err(map_style_workspace_error)
    }

    fn staging_dir(&self) -> Result<PathBuf, IdentitiesError> {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix)
            .map_err(|error| IdentitiesError::Io(io::Error::other(error.to_string())))?;
        let staging = identities_dir(&self.data_dir).join(format!(".staging-{}", hex(&suffix)));
        crate::library_fs::create_dir_all(&staging)?;
        Ok(staging)
    }

    /// Validate a complete staged profile and atomically add it to the index.
    fn promote_staged_profile(
        &self,
        staging: &Path,
        fingerprint: &str,
        display_name: String,
    ) -> Result<ProfileRecord, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        // Prove the staged key round-trips before the profile becomes real.
        let staged = NodeIdentity::load_established(&staging.join("node.key"))?;
        if staged.fingerprint() != fingerprint {
            return Err(IdentitiesError::Corrupt(
                "staged key does not match its fingerprint".into(),
            ));
        }
        let mut index = self.index.lock().expect("index lock poisoned");
        if index.profiles.iter().any(|p| p.fingerprint == fingerprint) {
            return Err(IdentitiesError::Conflict(
                "an identity with this fingerprint already exists here".into(),
            ));
        }
        let destination = profile_dir(&self.data_dir, &fingerprint);
        if destination.exists() {
            return Err(IdentitiesError::Corrupt(format!(
                "{} exists without an index entry",
                destination.display()
            )));
        }
        crate::search::promote_profile(&destination, || {
            crate::library_fs::create_dir_all(profiles_dir(&self.data_dir))?;
            crate::library_fs::rename(staging, &destination)?;
            // New profiles start opted out: separation is never weakened
            // silently (REQ-PAP-141).
            let record = ProfileRecord {
                fingerprint,
                display_name,
                state: ProfileState::Established,
                background_reception: false,
                accept_requests: false,
            };
            let mut next = index.clone();
            next.profiles.push(record.clone());
            if let Err(error) = write_index(&self.data_dir, &next) {
                // Fail closed: the profile directory must not outlive a failed
                // index commit as an orphan the loader would reject.
                let _ = crate::library_fs::rename(&destination, staging);
                return Err(error);
            }
            *index = next;
            Ok(record)
        })
        .map_err(IdentitiesError::Corrupt)?
    }
}

/// A live identity's documents as People presents them (issue #899).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct DocumentFootprint {
    pub documents: u64,
    pub bytes: u64,
}

/// Every document package (a directory holding `meta.json`, not one being
/// deleted) counts once, archived ones included; its bytes are the sizes of
/// the regular files inside it, symlinks never followed. A missing documents
/// directory is an identity with no documents.
fn footprint_of(documents: &Path) -> std::io::Result<DocumentFootprint> {
    fn bytes_in(directory: &Path) -> std::io::Result<u64> {
        let mut total = 0u64;
        for entry in crate::library_fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                total = total.saturating_add(bytes_in(&entry.path())?);
            } else if kind.is_file() {
                total = total.saturating_add(entry.metadata()?.len());
            }
        }
        Ok(total)
    }
    let mut footprint = DocumentFootprint {
        documents: 0,
        bytes: 0,
    };
    let entries = match crate::library_fs::read_dir(documents) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(footprint),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name
            .to_str()
            .is_none_or(|id| id.starts_with(".deleting-") || id.starts_with('.'))
        {
            continue;
        }
        let package = entry.path();
        if !package.join("meta.json").is_file() {
            continue;
        }
        footprint.documents += 1;
        footprint.bytes = footprint.bytes.saturating_add(bytes_in(&package)?);
    }
    Ok(footprint)
}
#[cfg(test)]
mod move_tests;
#[cfg(test)]
mod tests;

pub(crate) use lifecycle::atomic_write_owner_only;

/// The directory holding one directory per identity profile (DET-PAP-433).
pub fn profiles_directory(data_dir: &Path) -> PathBuf {
    lifecycle::profiles_dir(data_dir)
}

fn map_style_workspace_error(
    error: crate::style_workspace::StyleWorkspaceError,
) -> IdentitiesError {
    use crate::style_workspace::StyleWorkspaceError as E;
    match error {
        E::InvalidInput(message) => IdentitiesError::Invalid(message),
        E::Busy => {
            IdentitiesError::Busy("a style request is running; try again when it finishes".into())
        }
        E::Io(error) => IdentitiesError::Io(error),
        other => IdentitiesError::Corrupt(other.to_string()),
    }
}

/// Issue #1050: both locks a profile mutation holds, released together.
struct MutationGuard {
    _resolution: tokio::sync::OwnedRwLockWriteGuard<()>,
    _gate: tokio::sync::OwnedRwLockWriteGuard<()>,
}
