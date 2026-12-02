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
use super::restore::{self, Inspected, Summary};
use super::snapshot;
use super::state::{self, Failure, LastBackup, VaultState};
use crate::ledger::identity::NodeIdentity;
use crate::secrets;
use crate::store_client::StoreClient;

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
    not_open: Mutex<std::collections::HashSet<String>>,
    inspected: Mutex<Option<(Inspected, Instant)>>,
    pending_restore: Mutex<Option<Inspected>>,
    restore_committed: std::sync::atomic::AtomicBool,
    state_lock: Mutex<()>,
    lock: tokio::sync::Mutex<()>,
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
            not_open: Mutex::new(std::collections::HashSet::new()),
            inspected: Mutex::new(None),
            pending_restore: Mutex::new(None),
            restore_committed: std::sync::atomic::AtomicBool::new(false),
            state_lock: Mutex::new(()),
            lock: tokio::sync::Mutex::new(()),
        }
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
        if page.state != "on" || page.usage.is_some() {
            return page;
        }
        let Some(fingerprint) = self.state().fingerprint else {
            return page;
        };
        {
            let mut asked = self.usage_asked.lock().unwrap();
            if asked.is_some_and(|at| at.elapsed() < USAGE_ASK_INTERVAL) {
                return page;
            }
            *asked = Some(Instant::now());
        }
        if let Ok(Some(usage)) =
            tokio::time::timeout(USAGE_ASK_LIMIT, self.fetch_usage(&fingerprint)).await
        {
            self.usage.lock().unwrap().get_or_insert(usage);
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
                &recovery.access_public_key(),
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
            .change_recovery(&session, &recovery.access_public_key(), &wrapped)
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
        Some(outcome)
    }

    /// Every two minutes while the Vault is on: a metadata walk decides
    /// whether a backup is due (DET-PAP-371).
    pub fn spawn_schedule(self: &Arc<Self>) {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(super::backup::QUIET_WALK_INTERVAL);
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
        let inspected = restore::inspect(&self.client, code)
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
}
