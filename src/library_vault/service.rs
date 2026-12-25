//! The Vault service behind the local `/api/vault` routes (DET-PAP-373): the
//! page state, turning the Vault on, the one-time recovery code, backups by
//! schedule and on request, the writer role, deletion and restore.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;

use super::backup::{Backup, Outcome, ProgressView, Running, Schedule};
use super::keys::{self, RecoverySecret, VaultKey};
use super::pairing;
use super::record_sync;
use super::restore::{self, Inspected, Summary};
use super::snapshot;
use super::state::{self, Failure, LastBackup, VaultState};
use crate::ledger::identity::NodeIdentity;
use crate::secrets;
use crate::store_client::{StoreClient, VaultDevice};

const INSPECTED_FOR: Duration = Duration::from_secs(30 * 60);
/// How long the page waits for the Store when it asks for the space used,
/// and how often it asks again after a failed ask (DET-PAP-373).
const USAGE_ASK_LIMIT: Duration = Duration::from_secs(5);
const USAGE_ASK_INTERVAL: Duration = Duration::from_secs(60);

static SERVICE: OnceLock<Arc<VaultService>> = OnceLock::new();

/// Install the process's Vault service (once, at startup).
pub fn install(service: Arc<VaultService>) {
    let _ = SERVICE.set(service);
}

pub fn get() -> Option<Arc<VaultService>> {
    SERVICE.get().cloned()
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Usage {
    pub used_bytes: u64,
    pub quota_bytes: u64,
}

/// `GET /api/vault` (DET-PAP-373). No field ever holds a key, token or code.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PageState {
    pub state: &'static str,
    pub last_backup: Option<LastBackup>,
    pub running: bool,
    /// The running backup's phase and amount, null when none runs (DET-PAP-373).
    pub progress: Option<ProgressView>,
    /// The running restore's phase and amount, null when none runs (DET-PAP-373).
    pub restore_progress: Option<ProgressView>,
    pub failure: Option<Failure>,
    pub usage: Option<Usage>,
    pub restored: bool,
    pub code_saved_ms: Option<u64>,
    /// This computer holds a Store connection for the current identity.
    pub connected: bool,
    /// The current identity's public fingerprint, which a person not yet on
    /// the early-access list sends to whoever invited them (issue #1510).
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub web_pairing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<Vec<VaultDevice>>,
}

struct PendingSasApproval {
    approver_session: pairing::PairingApproverSession,
    pair_id: String,
    short_code: String,
    requester_public_key: String,
    requester_label: String,
    approver_public_key: String,
    include_keys: bool,
    fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingApprovalOutcome {
    Approved {
        label: String,
    },
    SasPending {
        pair_id: String,
        label: String,
        sas_code: String,
    },
}

pub struct VaultService {
    root: PathBuf,
    support: PathBuf,
    client: StoreClient,
    app_version: String,
    running: Running,
    /// What the running backup is doing (issue #1563).
    progress: super::backup::Progress,
    /// What the running restore is doing (issue #1566).
    restoring: super::backup::Progress,
    /// A backup was asked for and its task has not started yet; the page
    /// counts it as running so it follows the backup from the first answer.
    starting: std::sync::atomic::AtomicBool,
    schedule: Mutex<Schedule>,
    usage: Mutex<Option<Usage>>,
    usage_asked: Mutex<Option<Instant>>,
    devices: Mutex<Option<Vec<VaultDevice>>>,
    not_open: Mutex<std::collections::HashSet<String>>,
    inspected: Mutex<Option<(Inspected, Instant)>>,
    pending_restore: Mutex<Option<Inspected>>,
    pending_sas: Mutex<Option<PendingSasApproval>>,
    restore_committed: std::sync::atomic::AtomicBool,
    state_lock: Mutex<()>,
    lock: tokio::sync::Mutex<()>,
    sync_lock: tokio::sync::Mutex<()>,
    runtime: OnceLock<(
        Arc<crate::identities::IdentityRegistry>,
        Arc<crate::designs::DesignCatalog>,
    )>,
    protected: Mutex<Option<Arc<crate::protected_library::ProtectedLibraryHandle>>>,
}

pub(crate) fn periodic_interval(period: Duration) -> tokio::time::Interval {
    let mut ticker = tokio::time::interval(period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn random_account_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("the system random source failed: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// A refusal the page shows: a stable code and English text the page
/// localizes by code (DET-PAP-373).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Refusal {
    pub error: String,
    pub message: String,
}

impl Refusal {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            error: code.into(),
            message: message.into(),
        }
    }
}

fn from_store(error: crate::store_client::StoreError) -> Refusal {
    Refusal::new(&error.code, error.message)
}

impl VaultService {
    pub fn new(root: &Path, support: &Path, client: StoreClient, app_version: &str) -> Self {
        Self {
            root: root.to_path_buf(),
            support: support.to_path_buf(),
            client,
            app_version: app_version.into(),
            running: Running::default(),
            progress: Default::default(),
            restoring: Default::default(),
            starting: std::sync::atomic::AtomicBool::new(false),
            schedule: Mutex::new(Schedule::default()),
            usage: Mutex::new(None),
            usage_asked: Mutex::new(None),
            devices: Mutex::new(None),
            not_open: Mutex::new(std::collections::HashSet::new()),
            inspected: Mutex::new(None),
            pending_restore: Mutex::new(None),
            pending_sas: Mutex::new(None),
            restore_committed: std::sync::atomic::AtomicBool::new(false),
            state_lock: Mutex::new(()),
            lock: tokio::sync::Mutex::new(()),
            sync_lock: tokio::sync::Mutex::new(()),
            runtime: OnceLock::new(),
            protected: Mutex::new(None),
        }
    }

    pub fn attach_runtime(
        &self,
        identities: Arc<crate::identities::IdentityRegistry>,
        designs: Arc<crate::designs::DesignCatalog>,
    ) {
        let _ = self.runtime.set((identities, designs));
    }

    /// Issue #2459 / REQ-PAP-446: attach the protected-library handle so
    /// background Vault record sync skips read-only libraries and commits
    /// local writes through the mutation gate.
    pub fn attach_protected_library(
        &self,
        protected: Arc<crate::protected_library::ProtectedLibraryHandle>,
    ) {
        *self.protected.lock().unwrap() = Some(protected);
    }

    pub fn support(&self) -> &Path {
        &self.support
    }

    fn origin_matches(&self, value: &VaultState) -> bool {
        value
            .store_origin
            .as_deref()
            .is_none_or(|origin| origin == self.client.origin())
    }

    fn state(&self) -> VaultState {
        let _state = self.state_lock.lock().unwrap();
        let value = state::load(&self.support);
        if self.origin_matches(&value) {
            value
        } else {
            VaultState::default()
        }
    }

    fn update_state<T>(
        &self,
        f: impl FnOnce(&mut VaultState) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let _state = self.state_lock.lock().unwrap();
        let raw = state::load(&self.support);
        let mut value = if self.origin_matches(&raw) {
            raw
        } else {
            VaultState::default()
        };
        let out = f(&mut value)?;
        state::save(&self.support, &value).map_err(|error| Refusal::new("failed", error))?;
        Ok(out)
    }

    fn vault_key(&self, account_id: &str) -> Result<VaultKey, Refusal> {
        let stored = secrets::get_item(secrets::VAULT_SERVICE, account_id)
            .map_err(|error| Refusal::new("failed", error))?
            .ok_or_else(|| {
                Refusal::new("failed", "this computer no longer has the key of its Vault")
            })?;
        VaultKey::from_secret_string(&stored).map_err(|error| Refusal::new("failed", error))
    }

    fn page_inner(&self, current: Option<&str>) -> PageState {
        let value = self.state();
        let is_not_open = {
            let guard = self.not_open.lock().unwrap();
            match current {
                Some(fp) => guard.contains(fp),
                None => !guard.is_empty(),
            }
        };
        let state = if value.removing {
            "removing"
        } else if value.awaiting_recovery_confirmation {
            "recovery_code"
        } else if value.account_id.is_some() && (value.restored || !value.writer) {
            "kept_elsewhere"
        } else if value.account_id.is_some() && value.enabled {
            "on"
        } else if value.account_id.is_some() {
            "off_with_copy"
        } else if is_not_open {
            "not_open"
        } else {
            "off"
        };
        PageState {
            state,
            last_backup: value.last_backup.clone(),
            running: self.backup_running(),
            progress: self
                .backup_running()
                .then(|| self.progress.view().unwrap_or(ProgressView::STARTING)),
            restore_progress: self.restoring.view(),
            failure: value.last_failure.clone(),
            usage: self.usage.lock().unwrap().clone(),
            restored: value.restored,
            code_saved_ms: value.code_saved_ms,
            connected: current
                .is_some_and(|fp| matches!(self.client.device_token(fp), Ok(Some(_)))),
            fingerprint: current.map(str::to_string),
            web_pairing: state == "on",
            devices: (state == "on")
                .then(|| self.devices.lock().unwrap().clone())
                .flatten(),
        }
    }

    pub fn page(&self) -> PageState {
        self.page_inner(None)
    }

    /// The page as `GET /api/vault` answers it: while the Vault is on and the
    /// space used is unknown (as after a restart), ask the Store first, within
    /// a time limit and at most once a minute, so the meter shows without
    /// waiting for the next backup (DET-PAP-373).
    pub async fn page_with_usage(&self, current: &str) -> PageState {
        let page = self.page_as(current);
        if page.state != "on" {
            return page;
        }
        let Some(fingerprint) = self.state().fingerprint else {
            return page;
        };
        if page.usage.is_none() {
            let should_ask = {
                let mut asked = self.usage_asked.lock().unwrap();
                if asked.is_some_and(|at| at.elapsed() < USAGE_ASK_INTERVAL) {
                    false
                } else {
                    *asked = Some(Instant::now());
                    true
                }
            };
            if should_ask {
                if let Ok(Some(usage)) =
                    tokio::time::timeout(USAGE_ASK_LIMIT, self.fetch_usage(&fingerprint)).await
                {
                    self.usage.lock().unwrap().get_or_insert(usage);
                }
            }
        }
        if let Ok(Ok(list)) = tokio::time::timeout(
            USAGE_ASK_LIMIT,
            self.client.list_vault_devices(&fingerprint),
        )
        .await
        {
            *self.devices.lock().unwrap() = Some(list);
        }
        self.page_as(current)
    }

    /// The page for the current identity: whether this computer holds a
    /// Store connection for it (DET-PAP-373).
    pub fn page_as(&self, current: &str) -> PageState {
        self.page_inner(Some(current))
    }

    /// Disconnect this computer from the Store for the current identity:
    /// revoke the device token there and delete its item here. Only while
    /// no Vault is kept here, whose backups and deletion need the connection.
    pub async fn disconnect(&self, current: &str) -> Result<(), Refusal> {
        let _guard = self.lock.lock().await;
        if self.state().account_id.is_some() {
            return Err(Refusal::new(
                "vault_exists",
                "a Vault is kept here; delete its copy before disconnecting",
            ));
        }
        match self.client.disconnect(current).await {
            Ok(()) => Ok(()),
            Err(error) if error.code == "not_connected" => Ok(()),
            Err(error) => Err(from_store(error)),
        }
    }

    /// The space used and available, from a session's status.
    async fn fetch_usage(&self, fingerprint: &str) -> Option<Usage> {
        let session = self.client.open_session(fingerprint).await.ok()?;
        let status = self.client.status(&session).await.ok()?;
        Some(Usage {
            used_bytes: status.stored_bytes,
            quota_bytes: status.quota_bytes,
        })
    }

    /// Turn the Vault on: connect the identity, create the Vault with fresh
    /// keys, keep the vault key here, and return the recovery code once.
    pub async fn enable(&self, identity: &NodeIdentity) -> Result<String, Refusal> {
        let _guard = self.lock.lock().await;
        let current = self.state();
        if current.account_id.is_some() {
            return Err(Refusal::new(
                "vault_exists",
                "this computer already backs up to a Vault",
            ));
        }
        let fingerprint = identity.fingerprint();
        // An identity not on the early-access list is refused at connect
        // already (DET-PAP-369); the page shows it as not open.
        if let Err(error) = self.client.ensure_connected(identity, "Papyrus").await {
            if error.code == "vault_not_open" {
                self.not_open.lock().unwrap().insert(fingerprint);
            }
            return Err(from_store(error));
        }
        let vault = VaultKey::generate().map_err(|e| Refusal::new("failed", e))?;
        let recovery = RecoverySecret::generate().map_err(|e| Refusal::new("failed", e))?;
        let account_id = random_account_id().map_err(|e| Refusal::new("failed", e))?;
        let wrapped =
            keys::wrap(&vault, &recovery, &account_id).map_err(|e| Refusal::new("failed", e))?;
        match self
            .client
            .create_vault(
                &fingerprint,
                &account_id,
                &recovery.access_public_key_v2(),
                &wrapped,
            )
            .await
        {
            Ok((created, quota)) => {
                self.not_open.lock().unwrap().remove(&fingerprint);
                *self.usage.lock().unwrap() = Some(Usage {
                    used_bytes: 0,
                    quota_bytes: quota,
                });
                secrets::set_item(secrets::VAULT_SERVICE, &created, &vault.to_secret_string())
                    .map_err(|e| Refusal::new("failed", e))?;
                let origin = self.client.origin().to_string();
                self.update_state(|value| {
                    *value = VaultState {
                        account_id: Some(created),
                        fingerprint: Some(fingerprint),
                        store_origin: Some(origin),
                        writer: true,
                        awaiting_recovery_confirmation: true,
                        ..Default::default()
                    };
                    Ok(())
                })?;
                Ok(recovery.code())
            }
            Err(error) if error.code == "vault_not_open" => {
                self.not_open.lock().unwrap().insert(fingerprint);
                Err(from_store(error))
            }
            Err(error) => Err(from_store(error)),
        }
    }

    /// The user confirmed the code is saved: the Vault is on, and the first
    /// backup starts.
    pub async fn confirm_recovery_code(self: &Arc<Self>) -> Result<(), Refusal> {
        let _guard = self.lock.lock().await;
        self.update_state(|value| {
            if !value.awaiting_recovery_confirmation {
                return Err(Refusal::new(
                    "bad_request",
                    "there is no recovery code to confirm",
                ));
            }
            value.awaiting_recovery_confirmation = false;
            value.enabled = true;
            value.code_saved_ms = Some(now_ms());
            Ok(())
        })?;
        drop(_guard);
        self.start_backup();
        Ok(())
    }

    /// Make a new recovery code: the old one opens nothing afterwards.
    pub async fn new_recovery_code(&self) -> Result<String, Refusal> {
        let _guard = self.lock.lock().await;
        let current = self.state();
        let (Some(account_id), Some(fingerprint)) =
            (current.account_id.clone(), current.fingerprint.clone())
        else {
            return Err(Refusal::new("bad_request", "the Vault is off"));
        };
        let vault = self.vault_key(&account_id)?;
        let recovery = RecoverySecret::generate().map_err(|e| Refusal::new("failed", e))?;
        let wrapped =
            keys::wrap(&vault, &recovery, &account_id).map_err(|e| Refusal::new("failed", e))?;
        let session = self
            .client
            .open_session(&fingerprint)
            .await
            .map_err(from_store)?;
        self.client
            .change_recovery(&session, &recovery.access_public_key_v2(), &wrapped)
            .await
            .map_err(from_store)?;
        self.update_state(|value| {
            value.awaiting_recovery_confirmation = true;
            Ok(())
        })?;
        Ok(recovery.code())
    }

    /// Turn backups back on for a Vault whose copy is still kept.
    pub fn turn_on(self: &Arc<Self>) -> Result<(), Refusal> {
        self.update_state(|value| {
            if value.account_id.is_none() || !value.writer || value.removing {
                return Err(Refusal::new(
                    "bad_request",
                    "there is no Vault copy to keep backing up to",
                ));
            }
            value.enabled = true;
            Ok(())
        })?;
        self.start_backup();
        Ok(())
    }

    pub fn turn_off(&self) -> Result<(), Refusal> {
        self.update_state(|value| {
            value.enabled = false;
            value.awaiting_recovery_confirmation = false;
            Ok(())
        })
    }

    /// Keep backing up from this computer: connect the identity and claim
    /// the writer role.
    pub async fn claim_writer(self: &Arc<Self>, identity: &NodeIdentity) -> Result<(), Refusal> {
        let _guard = self.lock.lock().await;
        let current = self.state();
        let Some(account_id) = current.account_id.clone() else {
            return Err(Refusal::new("bad_request", "there is no Vault to keep"));
        };
        self.client
            .ensure_connected(identity, "Papyrus")
            .await
            .map_err(from_store)?;
        let fingerprint = identity.fingerprint();
        let session = self
            .client
            .open_session(&fingerprint)
            .await
            .map_err(from_store)?;
        if session.account_id != account_id {
            return Err(Refusal::new(
                "vault_missing",
                "this identity's Vault is not the one this library came from",
            ));
        }
        self.client
            .claim_writer(&session)
            .await
            .map_err(from_store)?;
        let origin = self.client.origin().to_string();
        self.update_state(|value| {
            value.fingerprint = Some(fingerprint);
            value.store_origin = Some(origin);
            value.writer = true;
            value.restored = false;
            value.enabled = true;
            value.last_failure = None;
            Ok(())
        })?;
        drop(_guard);
        self.start_backup();
        Ok(())
    }

    /// Delete the Vault's copy at the Store; the page shows it being removed
    /// until the Store says the Vault no longer exists.
    pub async fn delete_copy(self: &Arc<Self>) -> Result<(), Refusal> {
        let _guard = self.lock.lock().await;
        let current = self.state();
        let (Some(_), Some(fingerprint)) =
            (current.account_id.clone(), current.fingerprint.clone())
        else {
            return Err(Refusal::new(
                "bad_request",
                "there is no Vault copy to delete",
            ));
        };
        let session = self
            .client
            .open_session(&fingerprint)
            .await
            .map_err(from_store)?;
        self.client
            .delete_vault(&session)
            .await
            .map_err(from_store)?;
        self.update_state(|value| {
            value.enabled = false;
            value.removing = true;
            Ok(())
        })?;
        let service = Arc::clone(self);
        tokio::spawn(async move { service.await_removal().await });
        Ok(())
    }

    async fn await_removal(&self) {
        loop {
            let value = self.state();
            let (Some(account_id), Some(fingerprint)) =
                (value.account_id.clone(), value.fingerprint.clone())
            else {
                return;
            };
            if !value.removing {
                return;
            }
            match self.client.deletion(&fingerprint, &account_id).await {
                Ok(status) if !status.exists => {
                    let _ = secrets::delete_item(secrets::VAULT_SERVICE, &account_id);
                    let _ =
                        std::fs::remove_file(state::directory(&self.support).join("index.json"));
                    let _ = self.update_state(|state_val| {
                        if state_val.account_id.as_deref() == Some(account_id.as_str()) {
                            *state_val = VaultState::default();
                        }
                        Ok(())
                    });
                    *self.usage.lock().unwrap() = None;
                    return;
                }
                _ => tokio::time::sleep(Duration::from_secs(3)).await,
            }
        }
    }

    // ---- backups ----------------------------------------------------------

    /// Back up now: start one at once unless one is running.
    pub fn back_up_now(self: &Arc<Self>) -> Result<(), Refusal> {
        let value = self.state();
        if value.account_id.is_none() || !value.enabled || value.awaiting_recovery_confirmation {
            return Err(Refusal::new("bad_request", "the Vault is off"));
        }
        if self.backup_running() {
            return Err(Refusal::new("running", "a backup is already running"));
        }
        self.start_backup();
        Ok(())
    }

    fn backup_running(&self) -> bool {
        self.running.is_running() || self.starting.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn start_backup(self: &Arc<Self>) {
        self.starting
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let service = Arc::clone(self);
        tokio::spawn(async move { service.run_backup().await });
    }

    /// One backup with its state update. Walking and reading run off the
    /// async threads.
    pub async fn run_backup(self: &Arc<Self>) -> Option<Outcome> {
        let running = self.running.try_start();
        self.starting
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let running = running?;
        if self
            .restore_committed
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        let current = self.state();
        let (Some(account_id), Some(fingerprint)) =
            (current.account_id.clone(), current.fingerprint.clone())
        else {
            return None;
        };
        if !current.enabled || !current.writer || current.removing {
            return None;
        }
        let vault = match self.vault_key(&account_id) {
            Ok(vault) => vault,
            Err(refusal) => {
                let _ = self.update_state(|value| {
                    if value.account_id.as_deref() == Some(account_id.as_str())
                        && !value.removing
                        && !self
                            .restore_committed
                            .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        value.last_failure = Some(Failure {
                            code: "failed".into(),
                            reason: refusal.message.clone(),
                            at_ms: now_ms(),
                        });
                    }
                    Ok(())
                });
                return None;
            }
        };
        let _ = self.update_state(|value| {
            if value.account_id.as_deref() == Some(account_id.as_str()) && !value.removing {
                value.last_attempt_ms = Some(now_ms());
            }
            Ok(())
        });
        let account_for_backup = account_id.clone();
        let fp_for_backup = fingerprint.clone();
        let service = Arc::clone(self);
        let outcome = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(async {
                Backup {
                    root: &service.root,
                    support: &service.support,
                    client: &service.client,
                    fingerprint: &fp_for_backup,
                    account_id: &account_for_backup,
                    vault: &vault,
                    app_version: &service.app_version,
                    progress: &service.progress,
                }
                .run()
                .await
            })
        })
        .await
        .unwrap_or_else(|error| Outcome::Failed(error.to_string()));
        let refreshed_usage = if matches!(&outcome, Outcome::Committed { .. }) {
            self.fetch_usage(&fingerprint).await
        } else {
            None
        };
        if let Some(usage) = refreshed_usage {
            *self.usage.lock().unwrap() = Some(usage);
        }
        let _ = self.update_state(|value| {
            if self
                .restore_committed
                .load(std::sync::atomic::Ordering::SeqCst)
                || value.removing
                || value.account_id.as_deref() != Some(account_id.as_str())
            {
                return Ok(());
            }
            match &outcome {
                Outcome::Committed {
                    backup, signature, ..
                } => {
                    value.note_generation(&account_id, backup.generation_seq, backup.created_ms);
                    value.last_backup = Some(backup.clone());
                    value.committed_signature = Some(signature.clone());
                    value.last_failure = None;
                }
                Outcome::Unsettled => {}
                Outcome::Full => {
                    value.last_failure = Some(Failure {
                        code: "vault_full".into(),
                        reason: "Your Vault is full. Your last backup is still safe.".into(),
                        at_ms: now_ms(),
                    });
                }
                Outcome::KeptElsewhere => {
                    value.writer = false;
                    value.last_failure = Some(Failure {
                        code: "vault_kept_elsewhere".into(),
                        reason: "This Vault is now kept by another computer.".into(),
                        at_ms: now_ms(),
                    });
                }
                Outcome::Failed(reason) => {
                    value.last_failure = Some(Failure {
                        code: "failed".into(),
                        reason: reason.clone(),
                        at_ms: now_ms(),
                    });
                }
            }
            Ok(())
        });
        // Not running first, then no progress: the page never shows a stale
        // or a starting indicator for a backup that has ended.
        drop(running);
        self.progress.clear();
        if matches!(&outcome, Outcome::Committed { .. }) {
            if let Err(err) = self.sync_records_now().await {
                eprintln!("[papyrus] Vault record sync failed: {}", err.message);
            }
        }
        Some(outcome)
    }

    pub async fn sync_records_now(&self) -> Result<record_sync::SyncSummary, Refusal> {
        let Some((identities, designs)) = self.runtime.get() else {
            return Ok(record_sync::SyncSummary::default());
        };
        let (fingerprint, _account_id, vault_key) = self.active_vault()?;
        let runtime = identities
            .runtime_for(&fingerprint)
            .unwrap_or_else(|| identities.current());
        if runtime.fingerprint != fingerprint {
            return Ok(record_sync::SyncSummary::default());
        }
        let protected = self.protected.lock().unwrap().clone();
        if let Some(ref handle) = protected {
            if let Ok(Some(library)) = handle.active() {
                if !library.permits_mutation() {
                    return Ok(record_sync::SyncSummary::default());
                }
            }
        }
        let _guard = self.sync_lock.lock().await;
        let session = self
            .client
            .open_session(&fingerprint)
            .await
            .map_err(from_store)?;
        let summary = record_sync::sync_profile_records_protected(
            &self.support,
            &self.client,
            &session,
            &vault_key,
            &runtime,
            designs,
            protected.as_deref(),
        )
        .await
        .map_err(|m| Refusal::new("failed", m))?;
        if summary.pushed > 0 || summary.deleted > 0 {
            if let Ok(status) = self.client.status(&session).await {
                *self.usage.lock().unwrap() = Some(Usage {
                    used_bytes: status.stored_bytes,
                    quota_bytes: status.quota_bytes,
                });
            }
        }
        Ok(summary)
    }

    /// Every two minutes while the Vault is on: a metadata walk decides
    /// whether a backup is due (DET-PAP-371). Also runs periodic bidirectional
    /// `/records/*` sync every 15 seconds when runtime is attached.
    /// Issue #2459: both intervals use `MissedTickBehavior::Skip` so waking
    /// from sleep or hibernation never replays missed ticks against Keychain.
    pub fn spawn_schedule(self: &Arc<Self>) {
        let record_service = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = periodic_interval(Duration::from_secs(15));
            loop {
                ticker.tick().await;
                let value = record_service.state();
                if value.account_id.is_none()
                    || !value.enabled
                    || !value.writer
                    || value.awaiting_recovery_confirmation
                    || value.removing
                {
                    continue;
                }
                if let Err(err) = record_service.sync_records_now().await {
                    eprintln!("[papyrus] Vault record sync failed: {}", err.message);
                }
            }
        });
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = periodic_interval(super::backup::QUIET_WALK_INTERVAL);
            loop {
                ticker.tick().await;
                let value = service.state();
                if value.account_id.is_none()
                    || !value.enabled
                    || !value.writer
                    || value.awaiting_recovery_confirmation
                    || service.backup_running()
                {
                    continue;
                }
                let root = service.root.clone();
                let Ok(Ok(walked)) =
                    tokio::task::spawn_blocking(move || snapshot::walk(&root)).await
                else {
                    continue;
                };
                let walk = snapshot::signature(&walked);
                let due = service.schedule.lock().unwrap().due(
                    now_ms(),
                    &walk,
                    value.committed_signature.as_deref(),
                    value.last_attempt_ms,
                );
                if due {
                    service.run_backup().await;
                }
            }
        });
    }

    // ---- restore ----------------------------------------------------------

    pub async fn inspect(&self, code: &str) -> Result<Summary, Refusal> {
        let inspected = restore::inspect_with_floor(&self.client, code, Some(&self.support))
            .await
            .map_err(|message| {
                let code = match message.as_str() {
                    restore::NO_VAULT => "no_vault",
                    restore::UNREADABLE => "unreadable",
                    restore::MISTYPED => "mistyped",
                    _ => "failed",
                };
                Refusal::new(code, message)
            })?;
        let summary = inspected.summary();
        *self.inspected.lock().unwrap() = Some((inspected, Instant::now()));
        Ok(summary)
    }

    /// Restore the inspected backup into a verified library copy and stage
    /// the Vault key/state to be committed once the switch request succeeds.
    pub async fn materialize(&self) -> Result<String, Refusal> {
        let _guard = self.lock.lock().await;
        let Some((inspected, at)) = self.inspected.lock().unwrap().take() else {
            return Err(Refusal::new("bad_request", "enter the recovery code again"));
        };
        if at.elapsed() > INSPECTED_FOR {
            return Err(Refusal::new("bad_request", "enter the recovery code again"));
        }
        let copy = restore::materialize(&self.client, &inspected, &self.support, &self.restoring)
            .await
            .map_err(|message| {
                self.restoring.clear();
                Refusal::new(
                    if message == restore::UNREADABLE {
                        "unreadable"
                    } else {
                        "failed"
                    },
                    message,
                )
            })?;
        *self.pending_restore.lock().unwrap() = Some(inspected);
        // A complete copy: Papyrus now switches and starts again (DET-PAP-372).
        self.restoring.begin("switching", 0);
        Ok(copy.id)
    }

    /// Persist the restored Vault key and read-only state after the library-copy
    /// restore switch request has succeeded (issue #1853).
    pub fn commit_restore(&self) -> Result<(), Refusal> {
        let _state = self.state_lock.lock().unwrap();
        let Some(inspected) = self.pending_restore.lock().unwrap().take() else {
            return Err(Refusal::new("bad_request", "no pending restore to commit"));
        };
        restore::remember(&self.support, &self.client, &inspected)
            .map_err(|e| Refusal::new("failed", e))?;
        self.restore_committed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// The switch was refused after a complete copy: no restore runs any more.
    pub fn restore_ended(&self) {
        let _ = self.pending_restore.lock().unwrap().take();
        self.restoring.clear();
    }

    // ---- Web & multi-device pairing (issue #1964) -------------------------

    /// Fingerprint of the identity owning this library's active Vault, if any.
    pub fn active_vault_fingerprint(&self) -> Option<String> {
        let value = self.state();
        if value.account_id.is_some() && !value.removing {
            value.fingerprint
        } else {
            None
        }
    }

    fn active_vault(&self) -> Result<(String, String, VaultKey), Refusal> {
        let value = self.state();
        let account_id = value.account_id.ok_or_else(|| {
            Refusal::new(
                "vault_missing",
                "Turn on the Vault before connecting browsers.",
            )
        })?;
        if value.removing || !value.enabled || !value.writer {
            return Err(Refusal::new(
                "vault_kept_elsewhere",
                "Keep backing up from this computer before connecting browsers.",
            ));
        }
        let fingerprint = value.fingerprint.ok_or_else(|| {
            Refusal::new(
                "not_connected",
                "This identity is not connected to the Papyrus Store.",
            )
        })?;
        match self.client.device_token(&fingerprint) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(Refusal::new(
                    "not_connected",
                    "Your Papyrus Vault connection is missing on this computer. Open Settings → Vault to reconnect.",
                ));
            }
            Err(err) => return Err(Refusal::new("secret_store", err)),
        }
        let vault_key = self.vault_key(&account_id)?;
        Ok((fingerprint, account_id, vault_key))
    }

    /// Triggers an asynchronous Vault record sync without blocking interactive browser launch or pairing flows.
    pub fn spawn_background_record_sync(self: &Arc<Self>) {
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            let _ = svc.sync_records_now().await;
        });
    }

    pub async fn refresh_devices(&self, fingerprint: &str) {
        if let Ok(Ok(list)) =
            tokio::time::timeout(USAGE_ASK_LIMIT, self.client.list_vault_devices(fingerprint)).await
        {
            *self.devices.lock().unwrap() = Some(list);
        }
    }

    pub async fn approve_browser_pairing(
        &self,
        raw_code: &str,
        include_keys: bool,
    ) -> Result<PairingApprovalOutcome, Refusal> {
        let _guard = self.lock.lock().await;
        let parsed =
            pairing::parse_pairing_input(raw_code).map_err(|m| Refusal::new("bad_request", m))?;
        let (fingerprint, _account_id, vault_key) = self.active_vault()?;
        let lookup = self
            .client
            .lookup_pairing_by_code(&fingerprint, &parsed.short_code)
            .await
            .map_err(from_store)?;

        if let Some(expected_pk) = parsed.pk_commit {
            pairing::verify_pk_commitment(&lookup.requester_public_key, &expected_pk)
                .map_err(|m| Refusal::new("pk_mismatch", m))?;
            let bundle = pairing::build_secret_bundle(&vault_key, include_keys)
                .map_err(|m| Refusal::new("failed", m))?;
            let (approver_pub, sealed) = pairing::seal_pairing(
                &lookup.pair_id,
                &lookup.short_code,
                &lookup.requester_public_key,
                &bundle,
            )
            .map_err(|m| Refusal::new("bad_request", m))?;
            self.client
                .approve_pairing(
                    &fingerprint,
                    &lookup.pair_id,
                    &lookup.short_code,
                    &approver_pub,
                    &sealed,
                )
                .await
                .map_err(from_store)?;
            self.refresh_devices(&fingerprint).await;
            return Ok(PairingApprovalOutcome::Approved {
                label: lookup.requester_label,
            });
        }

        // Manual 8-character code path (issue #1996 / #2216): 2-step Vaudenay Commitment-SAS.
        let (approver_session, approver_pub, approver_nonce) =
            pairing::prepare_approver_session(&lookup.requester_public_key)
                .map_err(|m| Refusal::new("failed", m))?;
        let sas_commit = pairing::compute_sas_commit(
            &lookup.pair_id,
            &lookup.short_code,
            &lookup.requester_public_key,
            &approver_pub,
            &approver_nonce,
        );
        self.client
            .commit_pairing_sas(
                &fingerprint,
                &lookup.pair_id,
                &lookup.short_code,
                &approver_pub,
                &sas_commit,
            )
            .await
            .map_err(from_store)?;

        let mut req_nonce = None;
        for _ in 0..150 {
            let status = self
                .client
                .get_pairing_sas_status(&fingerprint, &lookup.pair_id)
                .await
                .map_err(from_store)?;
            if let Some(nonce) = status.requester_nonce {
                req_nonce = Some(nonce);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let Some(requester_nonce) = req_nonce else {
            return Err(Refusal::new(
                "pairing_timeout",
                "The other device did not respond to the verification handshake in time. Try again.",
            ));
        };

        self.client
            .reveal_pairing_sas(
                &fingerprint,
                &lookup.pair_id,
                &lookup.short_code,
                &approver_nonce,
            )
            .await
            .map_err(from_store)?;

        let sas_code = pairing::compute_sas_code(
            &lookup.pair_id,
            &lookup.short_code,
            &lookup.requester_public_key,
            &approver_pub,
            &requester_nonce,
            &approver_nonce,
        );
        let pair_id = lookup.pair_id.clone();
        let label = lookup.requester_label.clone();
        *self.pending_sas.lock().unwrap() = Some(PendingSasApproval {
            approver_session,
            pair_id: lookup.pair_id,
            short_code: lookup.short_code,
            requester_public_key: lookup.requester_public_key,
            requester_label: lookup.requester_label,
            approver_public_key: approver_pub,
            include_keys,
            fingerprint,
        });
        Ok(PairingApprovalOutcome::SasPending {
            pair_id,
            label,
            sas_code,
        })
    }

    pub async fn confirm_browser_pairing_sas(&self, pair_id: &str) -> Result<String, Refusal> {
        let _guard = self.lock.lock().await;
        let pending = {
            let mut slot = self.pending_sas.lock().unwrap();
            match slot.take() {
                Some(p) if p.pair_id == pair_id => p,
                Some(other) => {
                    *slot = Some(other);
                    return Err(Refusal::new(
                        "bad_request",
                        "No matching pending verification matches that pairing request.",
                    ));
                }
                None => {
                    return Err(Refusal::new(
                        "bad_request",
                        "No pairing verification is currently waiting for confirmation.",
                    ));
                }
            }
        };
        let (_fp, _account_id, vault_key) = self.active_vault()?;
        let bundle = pairing::build_secret_bundle(&vault_key, pending.include_keys)
            .map_err(|m| Refusal::new("failed", m))?;
        let sealed = pairing::seal_pairing_with_session(
            pending.approver_session,
            &pending.pair_id,
            &pending.short_code,
            &pending.requester_public_key,
            &bundle,
        )
        .map_err(|m| Refusal::new("bad_request", m))?;
        self.client
            .approve_pairing(
                &pending.fingerprint,
                &pending.pair_id,
                &pending.short_code,
                &pending.approver_public_key,
                &sealed,
            )
            .await
            .map_err(from_store)?;
        self.refresh_devices(&pending.fingerprint).await;
        Ok(pending.requester_label)
    }

    pub fn cancel_browser_pairing_sas(&self) {
        *self.pending_sas.lock().unwrap() = None;
    }

    pub async fn open_web_app_url(&self) -> Result<String, Refusal> {
        let _ = self.active_vault()?;
        Ok(pairing::browser_launch_url(
            std::env::var(pairing::WEB_URL_ENV).ok().as_deref(),
            std::env::var(crate::store_client::STORE_TEST_KEY_ENV)
                .ok()
                .as_deref(),
            crate::store_client::development_build(),
        ))
    }

    pub async fn revoke_device(&self, raw_device_id: &str) -> Result<(), Refusal> {
        let _guard = self.lock.lock().await;
        let device_id = raw_device_id.trim().to_ascii_lowercase();
        if device_id.len() != 16 || !device_id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Refusal::new("bad_request", "Unknown connected device."));
        }
        let (fingerprint, _account_id, _vault_key) = self.active_vault()?;
        self.client
            .revoke_vault_device(&fingerprint, &device_id)
            .await
            .map_err(from_store)?;
        self.refresh_devices(&fingerprint).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_vault::fake_store::FakeStore;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_896_the_page_knows_the_space_used_after_a_restart() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-896
        // COUNTEREXAMPLE: after a restart the meter stays hidden until the next backup; an unreachable Store blocks or fails the page; every poll asks the Store again.
        use crate::library_vault::backup::tests::{setup, write};
        use crate::library_vault::fake_store::FakeState;
        let setup = setup(1 << 30).await;
        write(
            &setup.root,
            "identities/profiles/x/documents/d/body.html",
            b"a document",
        );
        assert!(matches!(setup.back_up().await, Outcome::Committed { .. }));
        let on = VaultState {
            account_id: Some(setup.account_id.clone()),
            fingerprint: Some(setup.fingerprint.clone()),
            store_origin: Some(setup.fake.origin.clone()),
            enabled: true,
            writer: true,
            ..Default::default()
        };
        state::save(&setup.support, &on).unwrap();
        let stored =
            FakeState::stored_bytes(&setup.fake.state.lock().unwrap().vaults[&setup.account_id]);
        assert!(stored > 0);

        // A new service on the same support folder, as after a restart.
        let restarted = VaultService::new(
            &setup.root,
            &setup.support,
            StoreClient::with_origin(&setup.fake.origin),
            "test",
        );
        assert_eq!(
            restarted.page().usage,
            None,
            "nothing known before the first read"
        );
        let page = restarted.page_with_usage(&setup.fingerprint).await;
        assert_eq!(page.state, "on");
        assert_eq!(
            page.usage,
            Some(Usage {
                used_bytes: stored,
                quota_bytes: 1 << 30
            }),
            "the first read after a restart shows the space used"
        );

        // The Store does not answer: the page still answers, without usage,
        // and does not ask again within a minute.
        let unanswered = VaultService::new(
            &setup.root,
            &setup.support,
            StoreClient::with_origin(&setup.fake.origin),
            "test",
        );
        setup.fake.state.lock().unwrap().fail_next = 10;
        let page = unanswered.page_with_usage(&setup.fingerprint).await;
        assert_eq!(page.state, "on");
        assert_eq!(page.usage, None);
        assert_eq!(setup.fake.state.lock().unwrap().fail_next, 9, "asked once");
        let page = unanswered.page_with_usage(&setup.fingerprint).await;
        assert_eq!(page.usage, None);
        assert_eq!(
            setup.fake.state.lock().unwrap().fail_next,
            9,
            "not asked again within a minute"
        );
        setup.fake.state.lock().unwrap().fail_next = 0;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_1168_record_sync_refreshes_cached_usage() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-1168
        // COUNTEREXAMPLE: sync_records_now pushes remote encrypted records without refreshing VaultService.usage, leaving GET /api/vault used_bytes stale relative to Store stored_bytes.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let support = dir.path().join("support");
        let registry = Arc::new(
            crate::identities::IdentityRegistry::start(
                &data_dir,
                crate::identities::Transport::Disabled,
            )
            .await
            .unwrap(),
        );
        let designs = Arc::new(crate::designs::DesignCatalog::load(Path::new("designs")).unwrap());
        let runtime = registry.current();
        fake.allow(&runtime.fingerprint, 1 << 30);

        let service = Arc::new(VaultService::new(
            &data_dir,
            &support,
            StoreClient::with_origin(&fake.origin),
            "test",
        ));
        service.attach_runtime(Arc::clone(&registry), Arc::clone(&designs));
        service.enable(&runtime.identity).await.unwrap();
        service.confirm_recovery_code().await.unwrap();
        while service.backup_running() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let _ = service.sync_records_now().await.unwrap();
        let st = service.state();
        assert_eq!(
            st.fingerprint.as_deref(),
            Some(runtime.fingerprint.as_str())
        );
        assert!(
            st.last_backup.is_some(),
            "expected committed backup, state={st:?}"
        );
        let account_id = st.account_id.expect("vault account id");
        let before_page = service.page_with_usage(&runtime.fingerprint).await;
        assert!(before_page.usage.is_some());

        let plain_css = designs.css("plain").unwrap();
        let doc = runtime
            .store
            .create("Synced Note", "plain", plain_css)
            .unwrap();
        runtime
            .store
            .update(
                &doc.id,
                None,
                Some("<p>Fresh synced body.</p>"),
                plain_css,
                None,
            )
            .unwrap();
        assert_eq!(runtime.store.list().unwrap().len(), 1);
        let summary = service.sync_records_now().await.unwrap();
        assert!(summary.pushed > 0, "expected record push, got {summary:?}");

        let store_stored = crate::library_vault::fake_store::FakeState::stored_bytes(
            &fake.state.lock().unwrap().vaults[&account_id],
        );
        let after_page = service.page_with_usage(&runtime.fingerprint).await;
        assert_eq!(
            after_page.usage.map(|u| u.used_bytes),
            Some(store_stored),
            "GET /api/vault used_bytes must refresh after sync_records_now pushes remote records"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_950_the_page_follows_a_backup_from_its_first_answer_to_its_end() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-950
        // COUNTEREXAMPLE: the page answers running without progress, or a committed or failed backup leaves its progress behind.
        use crate::library_vault::backup::tests::{setup, write};
        let setup = setup(1 << 30).await;
        write(
            &setup.root,
            "identities/profiles/x/documents/d/body.html",
            b"a document",
        );
        secrets::set_item(
            secrets::VAULT_SERVICE,
            &setup.account_id,
            &setup.vault.to_secret_string(),
        )
        .unwrap();
        let on = VaultState {
            account_id: Some(setup.account_id.clone()),
            fingerprint: Some(setup.fingerprint.clone()),
            store_origin: Some(setup.fake.origin.clone()),
            enabled: true,
            writer: true,
            ..Default::default()
        };
        state::save(&setup.support, &on).unwrap();
        let service = Arc::new(VaultService::new(
            &setup.root,
            &setup.support,
            StoreClient::with_origin(&setup.fake.origin),
            "test",
        ));
        let idle = service.page();
        assert!(!idle.running);
        assert_eq!(idle.progress, None);

        let wait = || async {
            while service.backup_running() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        // Accepted: running, checking an amount not yet known.
        service.back_up_now().unwrap();
        let asked = service.page();
        assert!(asked.running);
        assert_eq!(asked.progress, Some(ProgressView::STARTING));
        wait().await;
        let done = service.page();
        assert!(done.last_backup.is_some(), "{:?}", done.failure);
        assert!(!done.running);
        assert_eq!(done.progress, None, "no progress after a committed backup");

        // A failed backup leaves no progress either.
        write(
            &setup.root,
            "identities/profiles/x/documents/d/body.html",
            b"a changed document",
        );
        setup.fake.state.lock().unwrap().fail_next = 100;
        service.back_up_now().unwrap();
        assert_eq!(
            service.page().progress,
            Some(ProgressView::STARTING),
            "the next backup starts fresh, not where the last one ended"
        );
        wait().await;
        setup.fake.state.lock().unwrap().fail_next = 0;
        let failed = service.page();
        assert!(failed.failure.is_some());
        assert!(!failed.running);
        assert_eq!(failed.progress, None, "no progress after a failed backup");
        let _ = secrets::delete_item(secrets::VAULT_SERVICE, &setup.account_id);
    }

    #[tokio::test]
    async fn ut_pap_897_disconnect_only_without_a_vault_here_and_the_saved_date() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-897
        // COUNTEREXAMPLE: a Vault in use loses its connection; the token stays valid at the Store or in the secret store after Disconnect; the saved date is missing.
        use crate::library_vault::backup::tests::setup;
        let setup = setup(1 << 30).await;
        let service = VaultService::new(
            &setup.root,
            &setup.support,
            StoreClient::with_origin(&setup.fake.origin),
            "test",
        );
        let revoked = || {
            setup
                .fake
                .state
                .lock()
                .unwrap()
                .tokens
                .values()
                .filter(|entry| entry.1)
                .count()
        };

        // A Vault kept here: Disconnect is refused and nothing changes.
        let kept = VaultState {
            account_id: Some(setup.account_id.clone()),
            fingerprint: Some(setup.fingerprint.clone()),
            store_origin: Some(setup.fake.origin.clone()),
            enabled: true,
            writer: true,
            ..Default::default()
        };
        state::save(&setup.support, &kept).unwrap();
        assert!(service.page_as(&setup.fingerprint).connected);
        assert_eq!(
            service
                .disconnect(&setup.fingerprint)
                .await
                .unwrap_err()
                .error,
            "vault_exists"
        );
        assert!(setup
            .client
            .device_token(&setup.fingerprint)
            .unwrap()
            .is_some());
        assert_eq!(revoked(), 0);

        // Confirming a code records when it was saved.
        state::save(
            &setup.support,
            &VaultState {
                awaiting_recovery_confirmation: true,
                enabled: false,
                ..kept.clone()
            },
        )
        .unwrap();
        let service = Arc::new(service);
        service.confirm_recovery_code().await.unwrap();
        let saved = service
            .page_as(&setup.fingerprint)
            .code_saved_ms
            .expect("the saved date");
        assert!(saved.abs_diff(now_ms()) < 60_000);
        while service.backup_running() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // No Vault here: Disconnect revokes at the Store and removes the item.
        state::save(&setup.support, &VaultState::default()).unwrap();
        let page = service.page_as(&setup.fingerprint);
        assert_eq!(page.state, "off");
        assert!(page.connected);
        service.disconnect(&setup.fingerprint).await.unwrap();
        assert_eq!(revoked(), 1, "the token is revoked at the Store");
        assert!(
            setup
                .client
                .device_token(&setup.fingerprint)
                .unwrap()
                .is_none(),
            "the item is gone"
        );
        assert!(!service.page_as(&setup.fingerprint).connected);
        service
            .disconnect(&setup.fingerprint)
            .await
            .expect("disconnecting again changes nothing");
    }

    #[tokio::test]
    async fn ut_pap_895_an_unlisted_identity_leaves_the_page_not_open_until_it_tries_again() {
        // CONFORMANCE: REQ-PAP-370 / UT-PAP-895
        // COUNTEREXAMPLE: a refusal at connect shows as a failure, a Vault is created for an unlisted identity, or access granted later needs a restart.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        let root = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&root).unwrap();
        let service = VaultService::new(
            &root,
            &support,
            StoreClient::with_origin(&fake.origin),
            "test",
        );
        let refusal = service.enable(&identity).await.unwrap_err();
        assert_eq!(refusal.error, "vault_not_open");
        assert_eq!(service.page().state, "not_open");
        // The page names the fingerprint to send (issue #1510, DET-PAP-373).
        assert_eq!(
            service.page_as(&identity.fingerprint()).fingerprint,
            Some(identity.fingerprint())
        );
        assert!(fake.state.lock().unwrap().vaults.is_empty());
        assert!(fake.state.lock().unwrap().tokens.is_empty());
        // Access granted later: Try again on the same service goes through.
        fake.allow(&identity.fingerprint(), 1 << 30);
        let code = service
            .enable(&identity)
            .await
            .expect("trying again once listed");
        assert!(code.starts_with("PV1-"), "a recovery code is shown");
        assert_eq!(service.page().state, "recovery_code");
        assert_eq!(fake.state.lock().unwrap().vaults.len(), 1);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_1154_desktop_approves_ecdh_pairing_handoff_and_revokes_devices() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
        // COUNTEREXAMPLE: Desktop cannot approve browser short codes, handoff fails to issue a claimable fragment, or revoking a connected device leaves it active.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        fake.allow(&identity.fingerprint(), 1 << 30);
        let root = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&root).unwrap();
        let service = Arc::new(VaultService::new(
            &root,
            &support,
            StoreClient::with_origin(&fake.origin),
            "test",
        ));
        service.enable(&identity).await.unwrap();
        service.confirm_recovery_code().await.unwrap();
        while service.backup_running() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        // 1. Secondary browser starts hybrid X-Wing pairing -> Desktop approves short code
        let mut req_seed = [0u8; papyrus_core::pairing::REQUESTER_SEED_BYTES];
        getrandom::fill(&mut req_seed).unwrap();
        let (req_pub, req_stored_seed) =
            papyrus_core::pairing::generate_requester_keypair(req_seed).unwrap();
        // CONFORMANCE: REQ-PAP-080 / UT-PAP-1166
        // COUNTEREXAMPLE: bypassing src/http_client.rs with a direct client constructor in src/ fails scripts/validate-security-policy.py.
        let http = crate::http_client::client();
        let start_json: serde_json::Value = http
            .post(format!("{}/v1/vaults/pair/start", fake.origin))
            .json(&serde_json::json!({ "requester_public_key": req_pub, "label": "Firefox Web" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let short_code = start_json["short_code"].as_str().unwrap();
        let pair_id = start_json["pair_id"].as_str().unwrap();
        let claim_secret = start_json["claim_secret"].as_str().unwrap();

        // 1. Secondary browser starts X-Wing pairing -> wrong #pk= commitment fails before sealing;
        // valid QR #pk= commitment approves in 1 step.
        let req_pk_commit = pairing::pk_commitment(&req_pub).unwrap();
        let bad_qr = format!(
            "papyrus-pair://v1/{short_code}#pk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        );
        let mismatch = service
            .approve_browser_pairing(&bad_qr, false)
            .await
            .unwrap_err();
        assert_eq!(mismatch.error, "pk_mismatch");

        let valid_qr = format!("papyrus-pair://v1/{short_code}#pk={req_pk_commit}");
        let approved = service
            .approve_browser_pairing(&valid_qr, false)
            .await
            .unwrap();
        assert_eq!(
            approved,
            PairingApprovalOutcome::Approved {
                label: "Firefox Web".into()
            }
        );

        let claim_res: serde_json::Value = http
            .get(format!("{}/v1/vaults/pair/{pair_id}", fake.origin))
            .header("x-papyrus-pair-claim", claim_secret)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(claim_res["status"], "approved");
        let approver_pub = claim_res["approver_public_key"].as_str().unwrap();
        let env_str = claim_res["encrypted_payload"].as_str().unwrap();
        let plain = papyrus_core::pairing::open_pairing_v2(
            &req_stored_seed,
            pair_id,
            short_code,
            approver_pub,
            env_str,
        )
        .unwrap();
        let bundle: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert!(bundle["vaultMasterKeyB64"].as_str().is_some());

        // 1b. Secondary browser starts manual 8-char code pairing -> Vaudenay Commitment-SAS
        // requires requester nonce, matching 6-digit SAS, and explicit confirm before sealing.
        let mut req2_seed = [0u8; papyrus_core::pairing::REQUESTER_SEED_BYTES];
        getrandom::fill(&mut req2_seed).unwrap();
        let (req2_pub, _) = papyrus_core::pairing::generate_requester_keypair(req2_seed).unwrap();
        let mut req2_nonce_bytes = [0u8; 16];
        getrandom::fill(&mut req2_nonce_bytes).unwrap();
        let req2_nonce = URL_SAFE_NO_PAD.encode(req2_nonce_bytes);
        let start2: serde_json::Value = http
            .post(format!("{}/v1/vaults/pair/start", fake.origin))
            .json(
                &serde_json::json!({ "requester_public_key": req2_pub, "label": "Manual Safari" }),
            )
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let code2 = start2["short_code"].as_str().unwrap().to_string();
        let pair2 = start2["pair_id"].as_str().unwrap().to_string();
        let secret2 = start2["claim_secret"].as_str().unwrap().to_string();
        let (desktop_sas, req2_sas) =
            tokio::join!(service.approve_browser_pairing(&code2, false), async {
                let mut app_pub = None;
                let mut commit = None;
                for _ in 0..200 {
                    let st: serde_json::Value = http
                        .get(format!("{}/v1/vaults/pair/{pair2}", fake.origin))
                        .header("x-papyrus-pair-claim", &secret2)
                        .send()
                        .await
                        .unwrap()
                        .json()
                        .await
                        .unwrap();
                    if st["status"] == "sas_commit" && app_pub.is_none() {
                        app_pub = st["approver_public_key"].as_str().map(str::to_string);
                        commit = st["sas_commit"].as_str().map(str::to_string);
                        let nonce_res = http
                            .post(format!("{}/v1/vaults/pair/{pair2}/sas-nonce", fake.origin))
                            .header("x-papyrus-pair-claim", &secret2)
                            .json(&serde_json::json!({ "requester_nonce": req2_nonce }))
                            .send()
                            .await
                            .unwrap();
                        assert!(nonce_res.status().is_success());
                    } else if st["status"] == "sas_verify" {
                        let app_nonce = st["approver_nonce"].as_str().unwrap();
                        let ap = app_pub.as_deref().unwrap();
                        let expected_commit =
                            pairing::compute_sas_commit(&pair2, &code2, &req2_pub, ap, app_nonce);
                        assert_eq!(expected_commit, commit.as_deref().unwrap());
                        return pairing::compute_sas_code(
                            &pair2,
                            &code2,
                            &req2_pub,
                            ap,
                            &req2_nonce,
                            app_nonce,
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                panic!("timed out waiting for Desktop sas_verify");
            });
        let PairingApprovalOutcome::SasPending {
            pair_id: pending_pair_id,
            label: pending_label,
            sas_code: desktop_code,
        } = desktop_sas.unwrap()
        else {
            panic!("expected SasPending for bare 8-char code");
        };
        assert_eq!(pending_label, "Manual Safari");
        assert_eq!(desktop_code, req2_sas);
        let confirmed_label = service
            .confirm_browser_pairing_sas(&pending_pair_id)
            .await
            .unwrap();
        assert_eq!(confirmed_label, "Manual Safari");

        // 2. Desktop Web app launch URL omits #connect= bearer secrets (issue #2019),
        //    never blocks on sync_lock / sync_records_now, and refuses missing Store device_token (issue #2160).
        let _held_sync = service.sync_lock.lock().await;
        let launch_url =
            tokio::time::timeout(Duration::from_millis(200), service.open_web_app_url())
                .await
                .expect("open_web_app_url must not block on sync_lock")
                .unwrap();
        assert!(!launch_url.contains("#connect="));
        drop(_held_sync);

        // 3. Connected devices lists Desktop + Firefox + Manual Safari; Desktop revokes Firefox cleanly
        let page = service.page_with_usage(&identity.fingerprint()).await;
        assert!(page.web_pairing);
        let devs = page.devices.expect("connected devices populated");
        assert_eq!(devs.len(), 3);
        let firefox = devs.iter().find(|d| d.label == "Firefox Web").unwrap();
        assert!(!firefox.current);
        service.revoke_device(&firefox.id).await.unwrap();
        let page_after = service.page_with_usage(&identity.fingerprint()).await;
        let devs_after = page_after.devices.unwrap();
        assert_eq!(devs_after.len(), 2);
        assert!(!devs_after.iter().any(|d| d.id == firefox.id));

        // 4. Missing Store device_token refuses open_web_app_url with not_connected
        let store_client = StoreClient::with_origin(&fake.origin);
        let _ = secrets::delete_item(
            secrets::STORE_SERVICE,
            &store_client.token_account(&identity.fingerprint()),
        );
        let disconnected = service.open_web_app_url().await.unwrap_err();
        assert_eq!(disconnected.error, "not_connected");

        if let Some(id) = state::load(&support).account_id {
            let _ = secrets::delete_item(secrets::VAULT_SERVICE, &id);
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn it_pap_414_hybrid_xwing_v2_and_v1_compat_device_pairing() {
        // CONFORMANCE: REQ-PAP-446 / IT-PAP-414
        // COUNTEREXAMPLE: Desktop VaultService seals hybrid X-Wing v2 requests as v1, skips
        // QR #pk= commitment over 1,216-byte hybrid public keys, or fails v1 transition requests.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        fake.allow(&identity.fingerprint(), 1 << 30);
        let root = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&root).unwrap();
        let service = Arc::new(VaultService::new(
            &root,
            &support,
            StoreClient::with_origin(&fake.origin),
            "test",
        ));
        service.enable(&identity).await.unwrap();
        service.confirm_recovery_code().await.unwrap();
        while service.backup_running() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        // 1. QR #pk= 1-step hybrid X-Wing v2 pairing
        let mut req1_seed = [0u8; papyrus_core::pairing::REQUESTER_SEED_BYTES];
        getrandom::fill(&mut req1_seed).unwrap();
        let (req1_pub, req1_stored_seed) =
            papyrus_core::pairing::generate_requester_keypair(req1_seed).unwrap();
        let http = crate::http_client::client();
        let start1: serde_json::Value = http
            .post(format!("{}/v1/vaults/pair/start", fake.origin))
            .json(
                &serde_json::json!({ "requester_public_key": req1_pub, "label": "Safari PQ Web" }),
            )
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let code1 = start1["short_code"].as_str().unwrap();
        let pair1 = start1["pair_id"].as_str().unwrap();
        let secret1 = start1["claim_secret"].as_str().unwrap();

        let bad_qr =
            format!("papyrus-pair://v1/{code1}#pk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        let mismatch = service
            .approve_browser_pairing(&bad_qr, false)
            .await
            .unwrap_err();
        assert_eq!(mismatch.error, "pk_mismatch");

        let commit1 = pairing::pk_commitment(&req1_pub).unwrap();
        let valid_qr = format!("papyrus-pair://v1/{code1}#pk={commit1}");
        let approved = service
            .approve_browser_pairing(&valid_qr, false)
            .await
            .unwrap();
        assert_eq!(
            approved,
            PairingApprovalOutcome::Approved {
                label: "Safari PQ Web".into()
            }
        );

        let claim1: serde_json::Value = http
            .get(format!("{}/v1/vaults/pair/{pair1}", fake.origin))
            .header("x-papyrus-pair-claim", secret1)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(claim1["status"], "approved");
        let app1_pub = claim1["approver_public_key"].as_str().unwrap();
        let env1_str = claim1["encrypted_payload"].as_str().unwrap();
        let env1_val: serde_json::Value = serde_json::from_str(env1_str).unwrap();
        assert_eq!(env1_val["v"], 2);
        assert_eq!(
            env1_val["suite"],
            papyrus_core::pairing::PAIRING_SUITE_XWING_V1
        );
        let plain1 = papyrus_core::pairing::open_pairing_v2(
            &req1_stored_seed,
            pair1,
            code1,
            app1_pub,
            env1_str,
        )
        .unwrap();
        let bundle1: serde_json::Value = serde_json::from_slice(&plain1).unwrap();
        assert!(bundle1["vaultMasterKeyB64"].as_str().is_some());

        // 2. Manual 8-char code 2-step Vaudenay Commitment-SAS with hybrid X-Wing v2
        let mut req2_seed = [0u8; papyrus_core::pairing::REQUESTER_SEED_BYTES];
        getrandom::fill(&mut req2_seed).unwrap();
        let (req2_pub, req2_stored_seed) =
            papyrus_core::pairing::generate_requester_keypair(req2_seed).unwrap();
        let mut req2_nonce_bytes = [0u8; 16];
        getrandom::fill(&mut req2_nonce_bytes).unwrap();
        let req2_nonce = URL_SAFE_NO_PAD.encode(req2_nonce_bytes);
        let start2: serde_json::Value = http
            .post(format!("{}/v1/vaults/pair/start", fake.origin))
            .json(&serde_json::json!({ "requester_public_key": req2_pub, "label": "Manual Safari PQ" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let code2 = start2["short_code"].as_str().unwrap().to_string();
        let pair2 = start2["pair_id"].as_str().unwrap().to_string();
        let secret2 = start2["claim_secret"].as_str().unwrap().to_string();

        let (desktop_sas, req2_sas) =
            tokio::join!(service.approve_browser_pairing(&code2, false), async {
                let mut app_pub = None;
                let mut commit = None;
                for _ in 0..200 {
                    let st: serde_json::Value = http
                        .get(format!("{}/v1/vaults/pair/{pair2}", fake.origin))
                        .header("x-papyrus-pair-claim", &secret2)
                        .send()
                        .await
                        .unwrap()
                        .json()
                        .await
                        .unwrap();
                    if st["status"] == "sas_commit" && app_pub.is_none() {
                        app_pub = st["approver_public_key"].as_str().map(str::to_string);
                        commit = st["sas_commit"].as_str().map(str::to_string);
                        let nonce_res = http
                            .post(format!("{}/v1/vaults/pair/{pair2}/sas-nonce", fake.origin))
                            .header("x-papyrus-pair-claim", &secret2)
                            .json(&serde_json::json!({ "requester_nonce": req2_nonce }))
                            .send()
                            .await
                            .unwrap();
                        assert!(nonce_res.status().is_success());
                    } else if st["status"] == "sas_verify" {
                        let app_nonce = st["approver_nonce"].as_str().unwrap();
                        let ap = app_pub.as_deref().unwrap();
                        let expected_commit =
                            pairing::compute_sas_commit(&pair2, &code2, &req2_pub, ap, app_nonce);
                        assert_eq!(expected_commit, commit.as_deref().unwrap());
                        return pairing::compute_sas_code(
                            &pair2,
                            &code2,
                            &req2_pub,
                            ap,
                            &req2_nonce,
                            app_nonce,
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
                panic!("timed out waiting for Desktop v2 sas_verify");
            });
        let PairingApprovalOutcome::SasPending {
            pair_id: pending_pair_id,
            label: pending_label,
            sas_code: desktop_code,
        } = desktop_sas.unwrap()
        else {
            panic!("expected SasPending for manual v2 code");
        };
        assert_eq!(pending_label, "Manual Safari PQ");
        assert_eq!(desktop_code, req2_sas);
        service
            .confirm_browser_pairing_sas(&pending_pair_id)
            .await
            .unwrap();

        let claim2: serde_json::Value = http
            .get(format!("{}/v1/vaults/pair/{pair2}", fake.origin))
            .header("x-papyrus-pair-claim", &secret2)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(claim2["status"], "approved");
        let plain2 = papyrus_core::pairing::open_pairing_v2(
            &req2_stored_seed,
            &pair2,
            &code2,
            claim2["approver_public_key"].as_str().unwrap(),
            claim2["encrypted_payload"].as_str().unwrap(),
        )
        .unwrap();
        let bundle2: serde_json::Value = serde_json::from_slice(&plain2).unwrap();
        assert!(bundle2["vaultMasterKeyB64"].as_str().is_some());

        if let Some(id) = state::load(&support).account_id {
            let _ = secrets::delete_item(secrets::VAULT_SERVICE, &id);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ut_pap_888_vault_interval_skips_missed_ticks() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: waking after sleep replays hundreds of missed ticks
        // back-to-back, hammering macOS Keychain SecItemCopyMatching and the Store.
        let mut ticker = periodic_interval(Duration::from_secs(15));
        let start = tokio::time::Instant::now();
        // Initial immediate tick.
        assert_eq!(ticker.tick().await, start);
        // Simulate a 25-minute hibernation (100 missed 15-second periods).
        tokio::time::advance(Duration::from_secs(15 * 100)).await;
        // One wake-up tick fires immediately…
        ticker.tick().await;
        // …and the next tick must wait a full period instead of bursting back-to-back.
        let next = tokio::time::timeout(Duration::from_secs(1), ticker.tick()).await;
        assert!(next.is_err(), "missed ticks must be skipped, not replayed");
    }
}
