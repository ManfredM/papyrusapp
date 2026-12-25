//! Protected, iCloud-backed Papyrus library generations (issue #171).
//!
//! The live stores keep their existing file-oriented API in an owner-only
//! machine-local cache.  A successful user mutation is not acknowledged until
//! this module has published a complete immutable generation to the protected
//! package. Startup uses the selected authenticated index; only legacy conversion
//! and explicit recovery perform complete verification. Outside cache edits are
//! never silently admitted as library truth.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod ancestry;
mod cleanup;
mod index_store;
pub(crate) mod path_index;
pub(crate) use index_store::read_scope as index_read_scope;
// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod choice_tests;
mod conversion;
mod copies;
mod discovery;
mod indexed;
mod progress;
mod startup;
// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod storage_it;
pub use copies::LibraryCopy;
pub use discovery::{seed_record, LibrarySummary, RequestResult, SwitchRequest};
pub use progress::MoveProgress;

/// Issue #1309 / DET-PAP-364: the server exits with this status after it
/// recorded a library-change request; the macOS host relaunches it.
pub const LIBRARY_CHANGE_EXIT_STATUS: i32 = 75;
/// DET-PAP-287: an occupied destination; the rest is the summary as JSON.
pub(crate) const DESTINATION_OCCUPIED_PREFIX: &str = "destination_occupied:";
/// DET-PAP-291: HEAD was advanced by another device; the rest is the message.
pub(crate) const LIBRARY_MOVED_ON_PREFIX: &str = "library_moved_on:";
static LIBRARY_CHANGE_EXIT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// True once this process recorded a library-change request and must end
/// with [`LIBRARY_CHANGE_EXIT_STATUS`].
pub fn library_change_exit_requested() -> bool {
    LIBRARY_CHANGE_EXIT.load(std::sync::atomic::Ordering::SeqCst)
}

fn occupied_error(summary: &LibrarySummary) -> String {
    format!(
        "{DESTINATION_OCCUPIED_PREFIX}{}",
        serde_json::to_string(summary).unwrap_or_default()
    )
}

/// The summary carried by an occupied-destination error, if it is one.
pub(crate) fn occupied_summary(error: &str) -> Option<LibrarySummary> {
    serde_json::from_str(error.strip_prefix(DESTINATION_OCCUPIED_PREFIX)?).ok()
}

/// DET-PAP-291 / DET-PAP-364: a library this Mac knows about but does not use.
#[derive(Debug, Clone)]
pub(crate) struct Discovered {
    summary: Option<LibrarySummary>,
    /// `available`, `arriving` or `occupied`.
    state: String,
    package: PathBuf,
    location_kind: String,
    /// Why discovery or joining did not complete, if it did not.
    reason: Option<String>,
}

/// The library a Use or Replace choice was shown for: the optional request
/// body `{source, library_id, generation}`. The server acts only on the
/// library it offered itself, and refuses a choice made for another one.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LibraryChoice {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub library_id: Option<String>,
    #[serde(default)]
    pub generation: Option<String>,
}

fn check_choice(summary: &LibrarySummary, expected: Option<&LibraryChoice>) -> Result<(), String> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected
        .library_id
        .as_deref()
        .is_some_and(|id| id != summary.library_id)
        || expected
            .generation
            .as_deref()
            .is_some_and(|generation| generation != summary.generation)
    {
        return Err("That library changed since it was shown. Review the choice again.".into());
    }
    Ok(())
}

fn location_kind_for(package: &Path) -> &'static str {
    let icloud = std::env::var_os("PAPYRUS_PROTECTED_LIBRARY_PACKAGE").map(PathBuf::from);
    if icloud.as_deref() == Some(package) {
        "icloud"
    } else {
        "custom"
    }
}

#[cfg(test)]
static TEST_LEASE_DURATION_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
type HeadHook = Box<dyn FnOnce()>;
#[cfg(test)]
thread_local! { static BEFORE_FIRST_HEAD: std::cell::RefCell<Option<HeadHook>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
thread_local! { static REPLACE_FAULT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

const AUTHORITY_FILE: &str = ".protected-library.json";
const SIGNING_KEY_FILE: &str = ".papyrus-library-signing-key";
const PACKAGE_NAME: &str = ".Papyrus Library.papyruslibrary";
const LEGACY_PACKAGE_NAME: &str = "Papyrus Library.papyruslibrary";
const NOTICE_NAME: &str = "Papyrus Library - Read Me.txt";
const NOTICE_CONTENT: &str = "Your Papyrus library is stored in this folder.\n\nThe library package is hidden to protect it from accidental changes. Do not delete or move this folder in Finder while Papyrus uses it. To move the library safely, open Papyrus → Settings → Storage and recovery.\n";
const PACKAGE_SCHEMA: u32 = 1;
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
struct WorkCount {
    inventory: usize,
    hash_bytes: u64,
    index_reads: usize,
    index_writes: usize,
    full_flushes: usize,
}
#[cfg(test)]
thread_local! { static WORK: std::cell::Cell<WorkCount> = const { std::cell::Cell::new(WorkCount { inventory: 0, hash_bytes: 0, index_reads: 0, index_writes: 0, full_flushes: 0 }) }; }
#[cfg(test)]
fn count_work(update: impl FnOnce(&mut WorkCount)) {
    WORK.with(|cell| {
        let mut value = cell.get();
        update(&mut value);
        cell.set(value);
    });
}

const INDEX_SCHEMA: u32 = 2;
pub(crate) const INTEGRITY_REPAIRED_PREFIX: &str = "library_integrity_repaired:";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryStatus {
    pub backend: String,
    pub display_location: String,
    pub library_id: String,
    pub generation: String,
    pub last_verified_unix_ms: u128,
    pub state: String,
    pub repaired_entries: usize,
    pub quarantined_entries: usize,
    pub writer_device: String,
    pub lease_epoch: u64,
    pub read_only: bool,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_progress: Option<MoveProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_progress: Option<progress::VerificationProgress>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Authority {
    schema: u32,
    library_id: String,
    package: PathBuf,
    #[serde(default = "icloud_location_kind")]
    location_kind: String,
    selected_generation: String,
    last_verified_unix_ms: u128,
    device_id: String,
    device_name: String,
    lease_epoch: u64,
    signer_public_key: String,
    #[serde(default)]
    cached_manifest: Option<Manifest>,
}

fn icloud_location_kind() -> String {
    "icloud".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Head {
    schema: u32,
    library_id: String,
    generation: String,
    lease: Lease,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Lease {
    device_id: String,
    device_name: String,
    epoch: u64,
    expires_unix_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Manifest {
    schema: u32,
    library_id: String,
    generation: String,
    parent: Option<String>,
    created_unix_ms: u128,
    lease: Lease,
    entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index_root: Option<String>,
    signer_public_key: String,
    signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) role: String,
    pub(crate) length: u64,
    pub(crate) sha256: String,
}

#[derive(Debug)]
struct MutableState {
    authority: Authority,
    repaired_entries: usize,
    quarantined_entries: usize,
    read_only: bool,
    unavailable_error: Option<String>,
    /// DET-PAP-291: the other device's lease expired but iCloud has not yet
    /// delivered the newest HEAD; the localized reason.
    arriving: Option<String>,
}

/// The process-wide generation publisher. The mutex serializes publication
/// and keeps HEAD/authority movement inseparable to callers.
#[derive(Debug)]
pub struct ProtectedLibrary {
    cache: PathBuf,
    support: PathBuf,
    state: Mutex<MutableState>,
    // DET-PAP-341: reads never join the publisher's filesystem work.
    status_snapshot: RwLock<LibraryStatus>,
    journal: std::sync::Arc<crate::library_fs::Journal>,
    reader: std::sync::Arc<indexed::IndexedReader>,
    /// Issue #1309: a competing library found while opening (a replaced
    /// package, or an iCloud duplicate package of another library).
    competing: Mutex<Option<Discovered>>,
}

struct LibraryStateGuard<'a> {
    state: MutexGuard<'a, MutableState>,
    snapshot: &'a RwLock<LibraryStatus>,
    reader: &'a indexed::IndexedReader,
}

impl std::ops::Deref for LibraryStateGuard<'_> {
    type Target = MutableState;
    fn deref(&self) -> &Self::Target {
        &self.state
    }
}
impl std::ops::DerefMut for LibraryStateGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.state
    }
}
impl Drop for LibraryStateGuard<'_> {
    fn drop(&mut self) {
        self.reader.update(
            &self.state.authority,
            self.state.unavailable_error.is_some(),
        );
        if let Ok(mut snapshot) = self.snapshot.write() {
            *snapshot = status_for(&self.state);
            #[cfg(test)]
            STATUS_WRITES.with(|written| written.borrow_mut().push(snapshot.state.clone()));
        }
    }
}

// UT-PAP-794: every status state this thread published, in order.
#[cfg(test)]
thread_local! { static STATUS_WRITES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) }; }

/// DET-PAP-291: the packaged process keeps this handle stable while Settings
/// initializes the first protected library. Request handlers and the mutation
/// boundary resolve the current library for every operation, so the first save
/// after migration cannot bypass generation publication.
#[derive(Debug)]
pub struct ProtectedLibraryHandle {
    cache: PathBuf,
    support: PathBuf,
    current: RwLock<Option<std::sync::Arc<ProtectedLibrary>>>,
    mutation_gate: std::sync::Arc<tokio::sync::Mutex<()>>,
    move_progress: std::sync::Arc<RwLock<Option<MoveProgress>>>,
    verification_progress: std::sync::Arc<RwLock<Option<progress::VerificationProgress>>>,
    /// Issue #1309: the discovered, arriving or occupied library on offer.
    discovered: RwLock<Option<Discovered>>,
    /// DET-PAP-364: a recorded request closes admission and ends the server.
    relaunch: std::sync::Arc<tokio::sync::Notify>,
    relaunching: std::sync::atomic::AtomicBool,
}

impl ProtectedLibraryHandle {
    /// Prepare the library before any identity store opens (DET-PAP-364) and
    /// keep what discovery found for Storage and recovery.
    pub fn prepare(cache: &Path, support: &Path) -> Result<Self, String> {
        let (library, discovered) = startup::run(support, || {
            ProtectedLibrary::prepare_environment(cache, support)
        })?;
        let handle = Self::new(cache, support, library);
        if let Ok(mut slot) = handle.discovered.write() {
            *slot = discovered;
        }
        Ok(handle)
    }

    /// True once a library-change request was recorded; mutations are refused.
    pub fn relaunching(&self) -> bool {
        self.relaunching.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// End the server with [`LIBRARY_CHANGE_EXIT_STATUS`] after in-flight
    /// responses finish.
    pub fn request_relaunch(&self) {
        self.relaunching
            .store(true, std::sync::atomic::Ordering::SeqCst);
        LIBRARY_CHANGE_EXIT.store(true, std::sync::atomic::Ordering::SeqCst);
        self.relaunch.notify_one();
    }

    pub async fn wait_for_relaunch(&self) {
        self.relaunch.notified().await
    }

    fn set_discovered(&self, discovered: Option<Discovered>) {
        if let Ok(mut slot) = self.discovered.write() {
            *slot = discovered;
        }
    }

    fn discovered(&self) -> Option<Discovered> {
        self.discovered.read().ok().and_then(|slot| slot.clone())
    }

    /// DET-PAP-291 choice API projection: the status plus the discovered
    /// library, this Mac's counts, the library copies, the one-library notice
    /// and the last request's outcome.
    pub fn status_json(&self) -> serde_json::Value {
        self.status_json_for(self.status())
    }

    /// The same projection around a status an action returned, so its own
    /// fields (a cleanup warning in `error`, the finished `move_progress`)
    /// reach the caller unchanged.
    pub fn status_json_for(&self, status: LibraryStatus) -> serde_json::Value {
        // Issue #1592 / DET-PAP-285: a conflict notice is checked again on
        // every status read and disappears once iCloud holds no unresolved
        // conflict version of HEAD (stale ones are resolved here too).
        if let Some(discovered) = self.discovered() {
            if discovered.reason.as_deref() == Some(discovery::HEAD_CONFLICT_REASON)
                && matches!(
                    discovery::settled_status(&discovered.package),
                    Some(Ok(item)) if !item.conflicts
                )
            {
                self.set_discovered(None);
                if let Ok(Some(library)) = self.active() {
                    if let Ok(mut competing) = library.competing.lock() {
                        *competing = None;
                    }
                }
            }
        }
        let foreign_live = status.read_only
            && self.active().ok().flatten().is_some_and(|library| {
                library.lock_state().is_ok_and(|state| {
                    state
                        .authority
                        .cached_manifest
                        .as_ref()
                        .is_some_and(|manifest| {
                            discovery::lease_state(&manifest.lease, &state.authority.device_id)
                                == "live"
                        })
                })
            });
        let writer_last_change = foreign_live
            .then(|| {
                self.active().ok().flatten().and_then(|library| {
                    library.lock_state().ok().and_then(|state| {
                        state
                            .authority
                            .cached_manifest
                            .as_ref()
                            .map(|manifest| manifest.created_unix_ms)
                    })
                })
            })
            .flatten();
        let mut value = serde_json::to_value(status).unwrap_or_default();
        let Some(object) = value.as_object_mut() else {
            return value;
        };
        if let Some(changed) = writer_last_change {
            object.insert(
                "writer_last_change_unix_ms".into(),
                serde_json::json!(changed),
            );
        }
        // Issue #1733: what the last package cleanup on this Mac did.
        if let Some(report) = self.cleanup_report() {
            object.insert(
                "package_cleanup".into(),
                serde_json::to_value(report).unwrap_or_default(),
            );
        }
        if let Some(discovered) = self.discovered() {
            let mut library = match &discovered.summary {
                Some(summary) => serde_json::to_value(summary).unwrap_or_default(),
                None => serde_json::json!({}),
            };
            if let Some(fields) = library.as_object_mut() {
                fields.insert("state".into(), discovered.state.clone().into());
                fields.insert(
                    "declined".into(),
                    discovered
                        .summary
                        .as_ref()
                        .is_some_and(|summary| discovery::is_declined(&self.support, summary))
                        .into(),
                );
                if let Some(reason) = &discovered.reason {
                    fields.insert("reason".into(), reason.clone().into());
                }
            }
            object.insert("discovered_library".into(), library);
            object.insert("this_mac".into(), self.this_mac());
        }
        // DET-PAP-291 / DET-PAP-365: the copies list is always part of the
        // status, empty when nothing was kept.
        object.insert(
            "library_copies".into(),
            serde_json::to_value(copies::list(&self.support)).unwrap_or_default(),
        );
        if std::env::var_os("PAPYRUS_PROTECTED_LIBRARY_PACKAGE").is_some() {
            object.insert("one_library_per_apple_id".into(), true.into());
        }
        if let Some(result) = discovery::read_result(&self.support) {
            object.insert(
                "last_request".into(),
                serde_json::to_value(result).unwrap_or_default(),
            );
        }
        value
    }

    /// This Mac's identity and document counts (DET-PAP-364).
    pub fn this_mac(&self) -> serde_json::Value {
        let (identities, documents) = discovery::count_library(&self.cache);
        serde_json::json!({"identities": identities, "documents": documents})
    }

    /// DET-PAP-291 Keep: decline that library id and generation. An occupied
    /// destination that was only offered for this action is withdrawn.
    pub fn keep_discovered(&self) -> Result<(), String> {
        let discovered = self
            .discovered()
            .ok_or("There is no other library to decide about.")?;
        if let Some(summary) = &discovered.summary {
            discovery::write_declined(&self.support, &summary.library_id, &summary.generation)?;
        }
        if discovered.state == "occupied" && self.active()?.is_none() {
            self.set_discovered(None);
        }
        Ok(())
    }

    /// DET-PAP-364 Use: record a `join` request. The caller answers 202 and
    /// then calls [`Self::request_relaunch`].
    pub fn use_discovered(&self, expected: Option<&LibraryChoice>) -> Result<(), String> {
        let _mutation = self.mutation_gate.blocking_lock();
        let discovered = self
            .discovered()
            .ok_or("There is no other library to use.")?;
        let summary = discovered
            .summary
            .as_ref()
            .filter(|_| matches!(discovered.state.as_str(), "available" | "occupied"))
            .ok_or("iCloud is still delivering that library. Try again in a moment.")?;
        check_choice(summary, expected)?;
        let mut request = discovery::new_request("join", "before-using-another-library")?;
        request.package = Some(discovered.package.clone());
        request.library_id = Some(summary.library_id.clone());
        request.generation = Some(summary.generation.clone());
        discovery::write_request(&self.support, &request)?;
        self.relaunching
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// DET-PAP-365 Restore: record a `restore` request for a listed copy.
    pub fn request_restore(&self, id: &str) -> Result<(), String> {
        let _mutation = self.mutation_gate.blocking_lock();
        if !copies::valid_id(id) || !copies::list(&self.support).iter().any(|copy| copy.id == id) {
            return Err("That library copy does not exist.".into());
        }
        let mut request = discovery::new_request("restore", "before-restoring-a-copy")?;
        request.copy_id = Some(id.into());
        discovery::write_request(&self.support, &request)?;
        self.relaunching
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    pub fn dismiss_request(&self) -> Result<(), String> {
        discovery::dismiss_result(&self.support)
    }

    /// DET-PAP-287 Replace: only while no other device holds a live lease.
    /// Keep the destination as a verified package copy, remove it under a
    /// coordinated write, then run the ordinary initialization.
    pub fn replace_destination(
        &self,
        expected: Option<&LibraryChoice>,
    ) -> Result<LibraryStatus, String> {
        // The destination the last refusal named: occupied, or the library
        // discovered at startup that stayed the standing offer.
        let discovered = self
            .discovered()
            .filter(|discovered| matches!(discovered.state.as_str(), "occupied" | "available"))
            .ok_or("There is no occupied library location to replace.")?;
        if let Some(summary) = &discovered.summary {
            check_choice(summary, expected)?;
        }
        {
            let _mutation = self.mutation_gate.blocking_lock();
            let package = discovered.package.clone();
            let manifest = verified_head(&package, None, None)?;
            let device_id = fs::read_to_string(self.support.join(".papyrus-device-id"))
                .map(|value| value.trim().to_string())
                .unwrap_or_default();
            if discovery::lease_state(&manifest.lease, &device_id) == "live" {
                return Err(format!(
                    "{} is working on that library, so it cannot be replaced now.",
                    manifest.lease.device_name
                ));
            }
            copies::keep_package(
                &self.support,
                &package,
                &manifest,
                "before-replacing-a-library",
            )?;
            match discovery::coordinator_run("remove", &[&package]) {
                Some(Ok((0, _))) => {}
                Some(Ok((code, _))) => {
                    return Err(format!(
                        "Storage coordination failed during remove ({code})."
                    ))
                }
                Some(Err(error)) => return Err(error.to_string()),
                None => fs::remove_dir_all(&package)
                    .map_err(|e| format!("cannot replace the library at that location: {e}"))?,
            }
            #[cfg(test)]
            if REPLACE_FAULT.with(|fault| fault.get()) {
                return Err("injected failure after the destination was removed".into());
            }
        }
        let status = self.migrate_to_package(&discovered.package, &discovered.location_kind)?;
        self.set_discovered(None);
        Ok(status)
    }
    pub fn new(cache: &Path, support: &Path, current: Option<ProtectedLibrary>) -> Self {
        let mutation_gate = std::sync::Arc::new(tokio::sync::Mutex::new(()));
        let competing = current
            .as_ref()
            .and_then(|library| library.competing.lock().ok().and_then(|c| c.clone()));
        let current = current.map(std::sync::Arc::new);
        if let Some(library) = &current {
            library
                .journal
                .set_publisher(library, mutation_gate.clone());
        }
        Self {
            cache: cache.canonicalize().unwrap_or_else(|_| cache.to_path_buf()),
            support: support
                .canonicalize()
                .unwrap_or_else(|_| support.to_path_buf()),
            current: RwLock::new(current),
            mutation_gate,
            move_progress: Default::default(),
            verification_progress: Default::default(),
            discovered: RwLock::new(competing),
            relaunch: Default::default(),
            relaunching: Default::default(),
        }
    }

    pub fn active(&self) -> Result<Option<std::sync::Arc<ProtectedLibrary>>, String> {
        self.current
            .read()
            .map(|library| library.clone())
            .map_err(|_| "protected library handle is poisoned".into())
    }

    pub fn status(&self) -> LibraryStatus {
        let mut status = match self.active() {
            Ok(Some(library)) => library.status(),
            Ok(None) => self.local_status(),
            Err(error) => LibraryStatus {
                backend: "Local library".into(),
                display_location: self.cache.display().to_string(),
                library_id: String::new(),
                generation: String::new(),
                last_verified_unix_ms: 0,
                state: "failed".into(),
                repaired_entries: 0,
                quarantined_entries: 0,
                writer_device: String::new(),
                lease_epoch: 0,
                read_only: true,
                error: Some(error),
                move_progress: None,
                verification_progress: None,
            },
        };
        status.move_progress = self.move_progress.read().ok().and_then(|p| p.clone());
        status.verification_progress = self
            .verification_progress
            .read()
            .ok()
            .and_then(|p| p.clone());
        status
    }

    // Admission precedes the mutation queue. The blocking worker owns both
    // guards, so closing a dialog or cancelling its HTTP request cannot release
    // the gate while verification still runs. REQ-PAP-346 / DET-PAP-341.
    pub async fn verify(self: &std::sync::Arc<Self>) -> Result<LibraryStatus, String> {
        let operation = progress::VerificationOperation::start(self.verification_progress.clone())?;
        let handle = self.clone();
        tokio::task::spawn_blocking(move || {
            let _mutation = handle.mutation_gate.blocking_lock();
            if let Ok(mut progress) = handle.move_progress.write() {
                *progress = None;
            }
            operation.verifying();
            let result = handle
                .active()
                .and_then(|library| {
                    library
                        .ok_or_else(|| "Choose a library folder before verifying it.".to_string())
                })
                .and_then(|library| library.verify_and_repair());
            operation.finish(&result);
            result.map(|_| handle.status())
        })
        .await
        .map_err(|e| format!("storage verification stopped: {e}"))?
    }

    pub fn reveal_path(&self) -> Result<PathBuf, String> {
        match self.active()? {
            Some(library) => library.package_path(),
            None => Ok(self.cache.clone()),
        }
    }

    pub fn migrate_to_folder(&self, folder: &Path) -> Result<LibraryStatus, String> {
        self.migrate_to_package(&folder.join(PACKAGE_NAME), "custom")
    }

    fn migrate_to_package(
        &self,
        package: &Path,
        location_kind: &str,
    ) -> Result<LibraryStatus, String> {
        let _mutation = self.mutation_gate.blocking_lock();
        if self.relaunching() {
            return Err("Papyrus is switching libraries.".into());
        }
        if let Ok(mut progress) = self.verification_progress.write() {
            if !progress.as_ref().is_some_and(|p| p.outcome == "running") {
                *progress = None;
            }
        }
        let operation = progress::Operation::start(self.move_progress.clone())?;
        let mut offered = package.to_path_buf();
        let result = (|| {
            // REQ-PAP-291 (issue #1309): a folder that holds a library under
            // the legacy package name holds a library too.
            let active = self.active()?;
            let recorded = active
                .as_ref()
                .and_then(|library| library.lock_state().ok())
                .map(|state| state.authority.package.clone());
            if let Some((legacy, summary)) =
                discovery::occupied_legacy_sibling(package, &self.cache, &self.support)?
            {
                if recorded.as_deref() != Some(legacy.as_path()) {
                    offered = legacy;
                    return Err(occupied_error(&summary));
                }
            }
            if let Some(library) = active {
                return library.migrate_to_package(package, location_kind);
            }
            let package = validate_destination_package(package, &self.cache, &self.support, None)?;
            // REQ-PAP-291 / DET-PAP-287 (issue #1334): the running app and the
            // recorded authority must agree after a failed move. The change
            // journal starts at this move's snapshot and is watching before
            // anything is published or recorded, so the step that failed in
            // 0.15.1 (the watcher not starting) now fails first; and any
            // failure after the authority write takes the record back, so
            // edits made after it stay this Mac's local library.
            // An occupied destination is refused before anything changes.
            if let discovery::Destination::Occupied(summary) =
                discovery::classify_destination(&package, &self.cache, &self.support)?
            {
                return Err(occupied_error(&summary));
            }
            let authority_path = self.support.join(AUTHORITY_FILE);
            let recorded_before = authority_path.exists();
            copies::reset_journal(&self.support);
            fs::create_dir_all(&self.cache)
                .map_err(|error| format!("cannot open the local library: {error}"))?;
            let journal =
                crate::library_fs::Journal::open_reporting(&self.cache, &self.support, &mut || {
                    progress::catching_up()
                })
                .map_err(|error| format!("cannot watch the library for changes: {error}"))?;
            let prepared = ProtectedLibrary::prepare_declared(
                &self.cache,
                &self.support,
                Some(package),
                location_kind,
            )
            .and_then(|library| {
                library.ok_or_else(|| {
                    "protected library initialization did not create authority".to_string()
                })
            });
            let library = match prepared {
                Ok(library) => library,
                Err(error) => {
                    drop(journal);
                    if !recorded_before {
                        roll_back_authority(&authority_path)?;
                    }
                    // The local library keeps no change journal.
                    copies::reset_journal(&self.support);
                    return Err(error);
                }
            };
            drop(journal);
            let status = library.status();
            let library = std::sync::Arc::new(library);
            library
                .journal
                .set_publisher(&library, self.mutation_gate.clone());
            *self
                .current
                .write()
                .map_err(|_| "protected library handle is poisoned")? = Some(library);
            Ok(status)
        })();
        operation.finish(&result);
        // REQ-PAP-291 / DET-PAP-291: an occupied destination is offered as a
        // choice; nothing was changed.
        match &result {
            Err(error) => {
                if let Some(summary) = occupied_summary(error) {
                    // REQ-PAP-290: the library discovered at startup stays the
                    // standing offer when it is the one this refusal names.
                    let standing = self.discovered().is_some_and(|discovered| {
                        discovered.state == "available"
                            && discovered.package == offered
                            && discovered
                                .summary
                                .as_ref()
                                .is_some_and(|known| known.library_id == summary.library_id)
                    });
                    self.set_discovered(Some(Discovered {
                        summary: Some(summary),
                        state: if standing { "available" } else { "occupied" }.into(),
                        package: offered.clone(),
                        location_kind: location_kind.into(),
                        reason: None,
                    }));
                }
            }
            Ok(_) => {
                if self
                    .discovered()
                    .is_some_and(|discovered| discovered.state == "occupied")
                {
                    self.set_discovered(None);
                }
            }
        }
        result.map(|mut status| {
            status.move_progress = self.move_progress.read().ok().and_then(|p| p.clone());
            status
        })
    }

    pub fn migrate_to_icloud(&self) -> Result<LibraryStatus, String> {
        let package = std::env::var_os("PAPYRUS_PROTECTED_LIBRARY_PACKAGE")
            .map(PathBuf::from)
            .ok_or_else(|| {
                "iCloud is unavailable. Sign in to iCloud Drive and try again.".to_string()
            })?;
        if let Some(parent) = package.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("iCloud is unavailable: {error}"))?;
        }
        self.migrate_to_package(&package, "icloud")
    }

    /// REQ-PAP-295: return the authenticated head to the machine-local cache
    /// before clearing the selected-folder writer authority. Only after local
    /// authority is durable is the former managed package removed.
    pub fn return_to_local(&self) -> Result<LibraryStatus, String> {
        let _mutation = self.mutation_gate.blocking_lock();
        if let Ok(mut progress) = self.verification_progress.write() {
            if !progress.as_ref().is_some_and(|p| p.outcome == "running") {
                *progress = None;
            }
        }
        let operation = progress::Operation::start(self.move_progress.clone())?;
        let result = (|| {
            let library = self
                .active()?
                .ok_or_else(|| "This library is already stored on this Mac.".to_string())?;
            let former_package = library.return_to_local()?;
            library
                .journal
                .set_authority(None)
                .map_err(|e| e.to_string())?;
            *self
                .current
                .write()
                .map_err(|_| "protected library handle is poisoned")? = None;
            let cleanup = remove_managed_location(&former_package);
            let mut status = self.local_status();
            if let Err(error) = cleanup {
                status.error = Some(error);
            }
            Ok(status)
        })();
        operation.finish(&result);
        result.map(|mut status| {
            status.move_progress = self.move_progress.read().ok().and_then(|p| p.clone());
            status
        })
    }

    fn local_status(&self) -> LibraryStatus {
        LibraryStatus {
            backend: "Local library".into(),
            display_location: self.cache.display().to_string(),
            library_id: String::new(),
            generation: String::new(),
            last_verified_unix_ms: 0,
            state: "local".into(),
            repaired_entries: 0,
            quarantined_entries: 0,
            writer_device: String::new(),
            lease_epoch: 0,
            read_only: false,
            error: None,
            move_progress: None,
            verification_progress: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(library: std::sync::Arc<ProtectedLibrary>) -> Self {
        Self {
            cache: library.cache.clone(),
            support: library.support.clone(),
            current: RwLock::new(Some(library)),
            mutation_gate: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            move_progress: std::sync::Arc::new(RwLock::new(None)),
            verification_progress: std::sync::Arc::new(RwLock::new(None)),
            discovered: RwLock::new(None),
            relaunch: std::sync::Arc::new(tokio::sync::Notify::new()),
            relaunching: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub async fn lock_mutation(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mutation_gate.lock().await
    }

    /// REQ-PAP-401 / DET-PAP-401 (issue #1587): change the library at startup
    /// the way a request does (`publish_mutation`): under the mutation gate,
    /// after admission, and published when `work` reports that it changed
    /// something. A library this Mac may not write now is left alone and
    /// `work` does not run, so the next start tries again. Without an active
    /// protected library `work` simply runs.
    pub async fn startup_mutation(
        &self,
        work: impl FnOnce() -> Result<bool, String>,
    ) -> Result<StartupMutation, String> {
        let Some(library) = self.active()? else {
            work()?;
            return Ok(StartupMutation::Done);
        };
        let _gate = self.lock_mutation().await;
        if library.admit_mutation().is_err() || !library.permits_mutation() {
            return Ok(StartupMutation::NotNow);
        }
        let checkpoint = library.mutation_checkpoint()?;
        match work() {
            Ok(false) => {}
            Ok(true) => library
                .commit()
                .map_err(|error| format!("{STARTUP_UNPUBLISHED_PREFIX}{error}"))?,
            Err(error) => {
                library.refuse_failed_mutation(checkpoint)?;
                return Err(error);
            }
        }
        Ok(StartupMutation::Done)
    }
}

/// What `ProtectedLibraryHandle::startup_mutation` did.
#[derive(Debug, PartialEq, Eq)]
pub enum StartupMutation {
    /// The work ran and anything it changed is published.
    Done,
    /// The library may not be written now; the work did not run.
    NotNow,
}

/// The prefix of a startup change that ran but could not be published; the
/// library has already returned to its last verified generation.
pub const STARTUP_UNPUBLISHED_PREFIX: &str = "startup change not published: ";

#[cfg(test)]
pub(crate) fn test_environment_lock() -> std::sync::MutexGuard<'static, ()> {
    tests::ENVIRONMENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ProtectedLibrary {
    fn from_state(cache: &Path, support: &Path, state: MutableState) -> Result<Self, String> {
        let snapshot = status_for(&state);
        // REQ-PAP-346 / DET-PAP-341 (issue #1325): replaying every change
        // since the saved cursor takes as long as macOS needs; once it runs
        // past a second, startup and a move both say so instead of looking stuck.
        let journal = crate::library_fs::Journal::open_reporting(cache, support, &mut || {
            startup::catching_up();
            progress::catching_up();
        })
        .map_err(|e| e.to_string())?;
        let reader = std::sync::Arc::new(indexed::IndexedReader::new(
            cache,
            support,
            &state.authority,
            state.unavailable_error.is_some(),
        ));
        journal
            .set_authority(Some(reader.clone()))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            cache: cache.to_path_buf(),
            support: support.to_path_buf(),
            state: Mutex::new(state),
            status_snapshot: RwLock::new(snapshot),
            journal,
            reader,
            competing: Mutex::new(None),
        })
    }

    fn lock_state(&self) -> Result<LibraryStateGuard<'_>, String> {
        Ok(LibraryStateGuard {
            state: self
                .state
                .lock()
                .map_err(|_| "library publisher lock is poisoned")?,
            snapshot: &self.status_snapshot,
            reader: &self.reader,
        })
    }
    /// Resolve the host-authorized package. Absence means this launch has no
    /// protected backend; a recorded authority may never be silently ignored.
    pub fn prepare_from_environment(cache: &Path, support: &Path) -> Result<Option<Self>, String> {
        startup::run(support, || Self::prepare_environment(cache, support))
            .map(|(library, _)| library)
    }

    /// DET-PAP-364 order: (1) carry out a recorded switch request, (2) follow
    /// a recorded authority, (3) otherwise discover the host-supplied iCloud
    /// package. Everything happens before any identity store opens.
    fn prepare_environment(
        cache: &Path,
        support: &Path,
    ) -> Result<(Option<Self>, Option<Discovered>), String> {
        if support.join(discovery::REQUEST_FILE).exists() {
            Self::carry_out_request(cache, support)?;
        }
        let authority_path = support.join(AUTHORITY_FILE);
        if authority_path.exists() {
            let library = Self::prepare_recorded(cache, support)?;
            let competing = library
                .as_ref()
                .and_then(|library| library.competing.lock().ok().and_then(|c| c.clone()));
            return Ok((library, competing));
        }
        let Some(package) =
            std::env::var_os("PAPYRUS_PROTECTED_LIBRARY_PACKAGE").map(PathBuf::from)
        else {
            return Ok((None, None));
        };
        if test_automatic_protected_library() {
            // The test-only automatic seam initializes an empty destination
            // or resumes this Mac's own interrupted initialization; anything
            // else follows startup discovery like a shipping launch.
            if !matches!(
                discovery::classify_destination(&package, cache, support)?,
                discovery::Destination::Occupied(_)
            ) {
                return Self::prepare_declared(cache, support, Some(package), "icloud")
                    .map(|library| (library, None));
            }
        }
        Ok(Self::discover_at_startup(cache, support, &package))
    }

    fn discover_at_startup(
        cache: &Path,
        support: &Path,
        package: &Path,
    ) -> (Option<Self>, Option<Discovered>) {
        let discovered = |state: &str, summary: Option<LibrarySummary>, reason: Option<String>| {
            Some(Discovered {
                summary,
                state: state.into(),
                package: package.to_path_buf(),
                location_kind: "icloud".into(),
                reason,
            })
        };
        match discovery::discover(package, cache, support) {
            discovery::Discovery::NoLibrary => (None, None),
            discovery::Discovery::Arriving(reason) => {
                (None, discovered("arriving", None, Some(reason)))
            }
            discovery::Discovery::Failed(error) => (
                None,
                discovered(
                    "failed",
                    None,
                    Some(format!(
                        "Papyrus found a library in iCloud but could not verify it: {error}"
                    )),
                ),
            ),
            discovery::Discovery::Available(manifest, summary) => {
                if !discovery::local_library_empty(cache) {
                    return (None, discovered("available", Some(summary), None));
                }
                match Self::join(
                    cache,
                    support,
                    package,
                    &manifest,
                    &summary,
                    "before-joining-icloud",
                ) {
                    Ok(library) => (Some(library), None),
                    Err(error) => (
                        None,
                        discovered(
                            "available",
                            Some(summary),
                            Some(format!(
                                "Papyrus could not join the library from iCloud: {error}"
                            )),
                        ),
                    ),
                }
            }
        }
    }

    /// DET-PAP-364: carry out `.protected-library-request.json`, record the
    /// outcome, then remove the request. A failure leaves the previous
    /// library active.
    fn carry_out_request(cache: &Path, support: &Path) -> Result<(), String> {
        let path = support.join(discovery::REQUEST_FILE);
        let request = read_json::<SwitchRequest>(&path);
        let (identity, kind, outcome) = match request {
            Err(error) => (
                String::new(),
                String::new(),
                Err(format!(
                    "The recorded library change could not be read: {error}"
                )),
            ),
            Ok(request) => {
                let outcome = if request.schema != 1 {
                    Err("The recorded library change has an unsupported format.".to_string())
                } else {
                    match request.kind.as_str() {
                        "join" => Self::carry_out_join(cache, support, &request),
                        "restore" => {
                            let declined = std::env::var_os("PAPYRUS_PROTECTED_LIBRARY_PACKAGE")
                                .map(PathBuf::from)
                                .and_then(|package| discovery::shallow_head(&package).ok())
                                .map(|manifest| (manifest.library_id, manifest.generation));
                            match request.copy_id.as_deref() {
                                Some(id) => copies::restore(support, cache, id, declined)
                                    .map(|_| copies::reset_journal(support)),
                                None => Err("The recorded restore names no library copy.".into()),
                            }
                        }
                        // The recorded-authority path below loads the newest head.
                        "reload" => Ok(()),
                        _ => Err("The recorded library change is not supported.".into()),
                    }
                };
                (request.request_id, request.kind, outcome)
            }
        };
        discovery::write_result(
            support,
            &RequestResult {
                request_id: identity,
                kind,
                outcome: if outcome.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                }
                .into(),
                error: outcome.err(),
            },
        )?;
        fs::remove_file(&path)
            .map_err(|e| format!("cannot clear the library change request: {e}"))?;
        sync_directory(support).map_err(|e| e.to_string())
    }

    fn carry_out_join(cache: &Path, support: &Path, request: &SwitchRequest) -> Result<(), String> {
        let package = request
            .package
            .as_deref()
            .ok_or("The recorded library change names no library.")?;
        let package = validate_absolute_package(package)?;
        let (manifest, summary) = match discovery::discover(&package, cache, support) {
            discovery::Discovery::Available(manifest, summary) => (manifest, summary),
            discovery::Discovery::NoLibrary => {
                return Err("The library to use is no longer there.".into())
            }
            discovery::Discovery::Arriving(reason) | discovery::Discovery::Failed(reason) => {
                return Err(reason)
            }
        };
        if request.library_id.as_deref() != Some(manifest.library_id.as_str()) {
            return Err("The library at that location was replaced by a different library.".into());
        }
        let recorded = request.generation.as_deref().unwrap_or_default();
        if manifest.generation != recorded {
            let previous =
                indexed::read_generation_header(&package, &manifest.library_id, recorded).map_err(
                    |_| "The chosen library generation is no longer available.".to_string(),
                )?;
            indexed::validate_selection(&package, &previous, &manifest)?;
        }
        let library = Self::join(
            cache,
            support,
            &package,
            &manifest,
            &summary,
            &request.reason,
        )?;
        drop(library);
        Ok(())
    }

    /// DET-PAP-364 join: keep this Mac's library as a copy, materialize the
    /// verified head into a staging cache, swap it in, then write authority
    /// and apply the DET-PAP-291 lease rules. A failure before the swap leaves
    /// the old cache and authority; after it, the copy's data moves back.
    fn join(
        cache: &Path,
        support: &Path,
        package: &Path,
        manifest: &Manifest,
        summary: &LibrarySummary,
        reason: &str,
    ) -> Result<Self, String> {
        startup::joining(&summary.computer, summary.last_change_unix_ms);
        fs::create_dir_all(support)
            .map_err(|error| format!("cannot create library support directory: {error}"))?;
        owner_directory(support).map_err(|error| error.to_string())?;
        let (device_id, device_name) = device_identity(support)?;
        let signing_key = library_signing_key(support)?;
        let manifest = verified_head(package, Some(&manifest.library_id), None)?;
        let staging = copies::staging_path(cache, "joining")?;
        let staged = (|| {
            materialize_fresh(&staging, package, &manifest, Some("joining"))?;
            verify_cache_exact(&staging, &manifest)
        })();
        if let Err(error) = staged {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        let had_authority = support.join(AUTHORITY_FILE).exists();
        let origin = if had_authority {
            copies::Origin::of_authority(support)
        } else {
            copies::Origin::default()
        };
        let kept = match copies::keep_by_rename(support, cache, reason, origin) {
            Ok(kept) => kept,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        let put_back = |kept: &Option<LibraryCopy>| {
            if let Some(kept) = kept {
                let directory = copies::root(support).join(&kept.id);
                if fs::rename(directory.join("data"), cache).is_ok() {
                    let _ = fs::remove_file(directory.join("copy.json"));
                    let _ = fs::remove_file(directory.join("authority.json"));
                    let _ = fs::remove_dir(&directory);
                }
            }
        };
        if let Err(error) = fs::rename(&staging, cache) {
            put_back(&kept);
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("cannot switch to the joined library: {error}"));
        }
        let selected = (|| {
            copies::reset_journal(support);
            copies::discard_derived(support)?;
            protect_package(package)
                .map_err(|error| format!("cannot protect the joined library package: {error}"))?;
            let manifest =
                conversion::convert(cache, package, &manifest, &device_id, &signing_key)?;
            let head: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
            let authority = Authority {
                schema: PACKAGE_SCHEMA,
                library_id: manifest.library_id.clone(),
                package: package.to_path_buf(),
                location_kind: location_kind_for(package).into(),
                selected_generation: manifest.generation.clone(),
                last_verified_unix_ms: now_ms(),
                device_id: device_id.clone(),
                device_name: device_name.clone(),
                lease_epoch: head.lease.epoch,
                signer_public_key: manifest.signer_public_key.clone(),
                cached_manifest: Some(manifest.clone()),
            };
            ensure_storage_notice_and_protect(package)?;
            write_json_atomic(&support.join(AUTHORITY_FILE), &authority)
                .map_err(|error| error.to_string())
        })();
        if let Err(error) = selected {
            if let Ok(trash) = copies::staging_path(cache, "abandoned") {
                if fs::rename(cache, &trash).is_ok() {
                    put_back(&kept);
                    let _ = fs::remove_dir_all(trash);
                }
            }
            return Err(error);
        }
        let _ = remove_obsolete_recoveries(support, &manifest.library_id);
        Self::prepare_recorded(cache, support)?
            .ok_or_else(|| "the joined library did not open".to_string())
    }

    /// DET-PAP-291: the recorded-authority path of `prepare_environment`.
    fn prepare_recorded(cache: &Path, support: &Path) -> Result<Option<Self>, String> {
        let authority_path = support.join(AUTHORITY_FILE);
        let discovered = std::env::var_os("PAPYRUS_PROTECTED_LIBRARY_PACKAGE").map(PathBuf::from);
        let (location_kind, declared) = if authority_path.exists() {
            let authority: Authority = read_json(&authority_path)
                .map_err(|error| format!("cannot read protected library authority: {error}"))?;
            let location_kind = match authority.location_kind.as_str() {
                "custom" => "custom",
                "icloud" => "icloud",
                _ => return Err("the recorded protected library location kind is invalid".into()),
            };
            let host_location_available = location_kind == "custom" || discovered.is_some();
            let declared = (host_location_available && authority.package.exists())
                .then_some(authority.package);
            (location_kind, declared)
        } else {
            ("icloud", discovered)
        };
        Self::prepare_declared(cache, support, declared, location_kind)
    }

    pub(crate) fn prepare_declared(
        cache: &Path,
        support: &Path,
        declared: Option<PathBuf>,
        initial_location_kind: &str,
    ) -> Result<Option<Self>, String> {
        let authority_path = support.join(AUTHORITY_FILE);
        let declared = if declared.is_none() && authority_path.exists() {
            let authority: Authority = read_json(&authority_path)
                .map_err(|error| format!("cannot read protected library authority: {error}"))?;
            if authority.location_kind == "custom" && authority.package.exists() {
                Some(authority.package)
            } else {
                None
            }
        } else {
            declared
        };
        if declared.is_none() && !authority_path.exists() {
            return Ok(None);
        }
        let package = match declared {
            Some(path) => validate_absolute_package(&path)?,
            None => {
                let authority: Authority = read_json(&authority_path)
                    .map_err(|error| format!("cannot read protected library authority: {error}"))?;
                let manifest = authority.cached_manifest.as_ref().ok_or_else(|| {
                    "the recorded library location is unavailable and this older authority record has no authenticated offline cache manifest"
                        .to_string()
                })?;
                if authority.schema != PACKAGE_SCHEMA
                    || manifest.library_id != authority.library_id
                    || manifest.generation != authority.selected_generation
                {
                    return Err(
                        "the recorded library location is unavailable and the offline authority is inconsistent"
                            .into(),
                    );
                }
                verify_manifest_signature(manifest, Some(&authority.signer_public_key))?;
                if manifest.schema != INDEX_SCHEMA {
                    verify_cache_exact(cache, manifest)?;
                }
                let error = format!(
                    "Papyrus knows this library is stored at {}, but that location is unavailable; the last verified library is read-only and no empty fallback was opened",
                    authority.package.display()
                );
                return Ok(Some(Self::from_state(
                    cache,
                    support,
                    MutableState {
                        authority,
                        repaired_entries: 0,
                        quarantined_entries: 0,
                        read_only: true,
                        unavailable_error: Some(error),
                        arriving: None,
                    },
                )?));
            }
        };
        // REQ-PAP-291 / DET-PAP-287: an occupied destination is refused before
        // anything, even this Mac's device identity or signing key, is written.
        if !authority_path.exists() && package.join("HEAD").exists() {
            if let discovery::Destination::Occupied(summary) =
                discovery::classify_destination(&package, cache, support)?
            {
                return Err(occupied_error(&summary));
            }
        }
        fs::create_dir_all(support)
            .map_err(|error| format!("cannot create library support directory: {error}"))?;
        owner_directory(support).map_err(|error| error.to_string())?;
        let (device_id, device_name) = device_identity(support)?;
        let signing_key = library_signing_key(support)?;
        let local_signer = signer_id(&signing_key.verifying_key());

        if authority_path.exists() {
            let authority: Authority = read_json(&authority_path).map_err(|e| e.to_string())?;
            if authority
                .cached_manifest
                .as_ref()
                .is_some_and(|manifest| manifest.schema == INDEX_SCHEMA)
            {
                return Self::prepare_indexed(cache, support, &package, authority).map(Some);
            }
        }

        let mut repaired_entries = 0;
        let mut quarantined_entries = 0;
        let authority = if authority_path.exists() {
            let mut authority: Authority = read_json(&authority_path)
                .map_err(|error| format!("cannot read protected library authority: {error}"))?;
            if authority.schema != PACKAGE_SCHEMA || authority.package != package {
                return Err(
                    "the resolved protected library does not match Papyrus's recorded authority"
                        .into(),
                );
            }
            if authority
                .cached_manifest
                .as_ref()
                .is_some_and(|m| m.schema == PACKAGE_SCHEMA && m.lease.device_id == device_id)
            {
                startup::begin();
            }
            let manifest = verified_head_for_authority(&package, &authority)?;
            if manifest.lease.epoch < authority.lease_epoch {
                return Err(
                    "protected library head attempted to move to an older lease epoch".into(),
                );
            }
            protect_package(&package)
                .map_err(|error| format!("cannot protect the recorded library package: {error}"))?;
            let outcome = materialize(cache, support, &package, &manifest)?;
            repaired_entries = outcome.0;
            quarantined_entries = outcome.1;
            let manifest =
                conversion::convert(cache, &package, &manifest, &device_id, &signing_key)?;
            authority.selected_generation = manifest.generation.clone();
            authority.last_verified_unix_ms = now_ms();
            authority.signer_public_key = manifest.signer_public_key.clone();
            authority.cached_manifest = Some(manifest.clone());
            let head: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
            authority.lease_epoch = head.lease.epoch;
            ensure_storage_notice_and_protect(&package)?;
            write_json_atomic(&authority_path, &authority).map_err(|error| error.to_string())?;
            remove_obsolete_recoveries(support, &authority.library_id)?;
            authority
        } else if package.join("HEAD").exists() {
            // REQ-PAP-291 / DET-PAP-287 (issue #1309): only this Mac's own
            // interrupted initialization is resumed here. Any other HEAD is an
            // occupied destination: nothing in the cache, authority, recovery
            // or package changes, and the user chooses.
            match discovery::classify_destination(&package, cache, support)? {
                discovery::Destination::OwnResume => {}
                discovery::Destination::Occupied(summary) => return Err(occupied_error(&summary)),
                discovery::Destination::Empty => {
                    return Err(
                        "the library destination changed while it was checked; retry".into(),
                    )
                }
            }
            let mut manifest = verified_head(&package, None, Some(&local_signer))?;
            // REQ-PAP-291 / DET-PAP-287 (issue #1334): this Mac's unfinished
            // move resumes from what its library holds now. Edits made after
            // the failed attempt are published as the next generation, never
            // quarantined against the older copy.
            if verify_cache_exact(cache, &manifest).is_err() {
                let head: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
                let lease = Lease {
                    expires_unix_ms: lease_expiry(),
                    ..head.lease
                };
                publish(
                    cache,
                    &package,
                    &manifest.library_id,
                    Some(&manifest.generation),
                    &lease,
                    &signing_key,
                )?;
                manifest =
                    verified_head(&package, Some(&manifest.library_id), Some(&local_signer))?;
            }
            protect_package(&package)
                .map_err(|error| format!("cannot protect the adopted library package: {error}"))?;
            retain_local_recovery(support, &package, &manifest)?;
            let outcome = materialize(cache, support, &package, &manifest)?;
            repaired_entries = outcome.0;
            quarantined_entries = outcome.1;
            let manifest =
                conversion::convert(cache, &package, &manifest, &device_id, &signing_key)?;
            let authority = Authority {
                schema: PACKAGE_SCHEMA,
                library_id: manifest.library_id.clone(),
                package: package.clone(),
                location_kind: initial_location_kind.into(),
                selected_generation: manifest.generation.clone(),
                last_verified_unix_ms: now_ms(),
                device_id: device_id.clone(),
                device_name: device_name.clone(),
                lease_epoch: read_json::<Head>(&package.join("HEAD"))
                    .map_err(|e| e.to_string())?
                    .lease
                    .epoch,
                signer_public_key: manifest.signer_public_key.clone(),
                cached_manifest: Some(manifest.clone()),
            };
            let notice_created = ensure_storage_notice_and_protect(&package)?;
            progress::phase("selecting");
            if let Err(error) = write_json_atomic(&authority_path, &authority) {
                if notice_created {
                    let _ = remove_storage_notice(&package);
                }
                return Err(error.to_string());
            }
            #[cfg(test)]
            fail_after_authority_write()?;
            // Issue #1334: removing the superseded recovery is cleanup; the
            // authority is already recorded, so it never fails the move.
            let _ = remove_obsolete_recoveries(support, &authority.library_id);
            authority
        } else {
            // Explicit initialization publishes and reopens before the
            // authority record can select the chosen folder. The source cache
            // is deliberately retained as the local recovery generation.
            fs::create_dir_all(cache)
                .map_err(|error| format!("cannot open legacy library: {error}"))?;
            let library_id = resume_or_initialize_package(&package, &random_id()?)?;
            let lease = Lease {
                device_id: device_id.clone(),
                device_name: device_name.clone(),
                epoch: 1,
                expires_unix_ms: lease_expiry(),
            };
            // DET-PAP-287: the first HEAD is created only if none appeared
            // since classification; otherwise that library is occupied.
            let manifest = match publish_first(cache, &package, &library_id, &lease, &signing_key) {
                Ok(manifest) => manifest,
                Err(FirstPublish::HeadExists) => {
                    // The index cache built for the library that was not
                    // published is ours alone; the working cache stays as it was.
                    if let Ok(stale_cache) = index_cache(cache, &library_id) {
                        let _ = fs::remove_dir_all(stale_cache);
                    }
                    let _ = fs::remove_dir(cache.join(".papyrus-index"));
                    let summary = discovery::shallow_head(&package).and_then(|manifest| {
                        discovery::summarize(&package, &manifest, cache, support)
                    })?;
                    return Err(occupied_error(&summary));
                }
                Err(FirstPublish::Failed(error)) => return Err(error),
            };
            let reopened = verified_head(&package, Some(&library_id), Some(&local_signer))?;
            if reopened.generation != manifest.generation {
                return Err(
                    "published migration generation did not reopen as the package head".into(),
                );
            }
            retain_local_recovery(support, &package, &reopened)?;
            let authority = Authority {
                schema: PACKAGE_SCHEMA,
                library_id,
                package: package.clone(),
                location_kind: initial_location_kind.into(),
                selected_generation: reopened.generation.clone(),
                last_verified_unix_ms: now_ms(),
                device_id: device_id.clone(),
                device_name: device_name.clone(),
                lease_epoch: 1,
                signer_public_key: local_signer,
                cached_manifest: Some(reopened.clone()),
            };
            let notice_created = ensure_storage_notice_and_protect(&package)?;
            progress::phase("selecting");
            if let Err(error) = write_json_atomic(&authority_path, &authority) {
                if notice_created {
                    let _ = remove_storage_notice(&package);
                }
                return Err(error.to_string());
            }
            #[cfg(test)]
            fail_after_authority_write()?;
            // Issue #1334: removing the superseded recovery is cleanup; the
            // authority is already recorded, so it never fails the move.
            let _ = remove_obsolete_recoveries(support, &authority.library_id);
            authority
        };

        Ok(Some(Self::from_state(
            cache,
            support,
            MutableState {
                read_only: read_json::<Head>(&package.join("HEAD"))
                    .map(|head| {
                        head.lease.device_id != device_id && head.lease.expires_unix_ms > now_ms()
                    })
                    .unwrap_or(true),
                authority,
                repaired_entries,
                quarantined_entries,
                unavailable_error: None,
                arriving: None,
            },
        )?))
    }

    /// Publish the cache as a child generation and reopen it before success.
    /// On failure, restore the previously selected verified generation.
    pub(crate) fn mutation_checkpoint(&self) -> Result<u64, String> {
        self.journal.checkpoint().map_err(|e| e.to_string())
    }
    pub(crate) fn refuse_failed_mutation(&self, checkpoint: u64) -> Result<(), String> {
        if self.mutation_checkpoint()? == checkpoint {
            return Ok(());
        }
        let message="A failed request left unacknowledged library changes. Open Storage and recovery and Retry before saving.";
        self.journal.latch(message).map_err(|e| e.to_string())?;
        let mut state = self.lock_state()?;
        state.read_only = true;
        state.unavailable_error = Some(message.into());
        Ok(())
    }

    pub fn commit(&self) -> Result<(), String> {
        if self
            .state
            .lock()
            .map_err(|_| "library publisher lock is poisoned")?
            .authority
            .cached_manifest
            .as_ref()
            .is_some_and(|manifest| manifest.schema == INDEX_SCHEMA)
        {
            return self.commit_indexed();
        }
        let mut state = self.lock_state()?;
        let package = state.authority.package.clone();
        let current_head: Head = read_json(&package.join("HEAD"))
            .map_err(|e| format!("cannot read writer lease: {e}"))?;
        if current_head.lease.device_id != state.authority.device_id
            || current_head.lease.epoch != state.authority.lease_epoch
        {
            state.read_only = true;
            if let Ok(previous) = verified_generation(
                &package,
                &state.authority.library_id,
                &state.authority.selected_generation,
                Some(&state.authority.signer_public_key),
            ) {
                let _ = materialize(&self.cache, &self.support, &package, &previous);
            }
            return Err(format!(
                "{} owns this library; take over explicitly before saving",
                current_head.lease.device_name
            ));
        }
        let previous = verified_generation(
            &package,
            &state.authority.library_id,
            &state.authority.selected_generation,
            Some(&state.authority.signer_public_key),
        )?;
        let signing_key = library_signing_key(&self.support)?;
        let renewed = Lease {
            device_id: state.authority.device_id.clone(),
            device_name: state.authority.device_name.clone(),
            epoch: state.authority.lease_epoch,
            expires_unix_ms: lease_expiry(),
        };
        match publish(
            &self.cache,
            &package,
            &state.authority.library_id,
            Some(&previous.generation),
            &renewed,
            &signing_key,
        ) {
            Ok(published) => {
                let reopened = verified_head(
                    &package,
                    Some(&state.authority.library_id),
                    Some(&state.authority.signer_public_key),
                )?;
                if reopened.generation != published.generation {
                    let _ = materialize(&self.cache, &self.support, &package, &previous);
                    return Err("protected generation did not reopen as the published head".into());
                }
                state.authority.selected_generation = reopened.generation.clone();
                state.authority.last_verified_unix_ms = now_ms();
                state.authority.cached_manifest = Some(reopened);
                write_json_atomic(&self.support.join(AUTHORITY_FILE), &state.authority)
                    .map_err(|error| error.to_string())?;
                Ok(())
            }
            Err(error) => {
                let _ = materialize(&self.cache, &self.support, &package, &previous);
                Err(error)
            }
        }
    }

    pub fn verify_and_repair(&self) -> Result<LibraryStatus, String> {
        let _io = self.journal.lock_io().map_err(|e| e.to_string())?;
        self.journal
            .ensure_closed_writers()
            .map_err(|e| e.to_string())?;
        let mut state = self.lock_state()?;
        // REQ-PAP-346: every failure, including the final native barrier,
        // retains read-only recovery. The guard restores the prior reader.
        state.read_only = true;
        state.unavailable_error = Some(
            "Library verification has not completed. Open Storage and recovery and Retry.".into(),
        );
        self.reader.update(&state.authority, true);
        self.journal.begin_audit().map_err(|e| e.to_string())?;
        let pending = self.journal.snapshot().map_err(|e| e.to_string())?;
        let package = state.authority.package.clone();
        indexed::validate_head_selection(&package, &state.authority)?;
        let manifest = verified_head_with_cache(
            &package,
            Some(&state.authority.library_id),
            Some(&state.authority.signer_public_key),
            Some(&self.cache),
        )?;
        if let Some(previous) = &state.authority.cached_manifest {
            indexed::validate_selection(&package, previous, &manifest)?;
        }
        protect_package(&package)
            .map_err(|error| format!("cannot protect the verified library package: {error}"))?;
        let (repaired, quarantined) = materialize(&self.cache, &self.support, &package, &manifest)?;
        let head: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
        if head.generation != manifest.generation
            || head.lease != manifest.lease
            || head.schema != manifest.schema
            || head.library_id != manifest.library_id
        {
            return Err("library selection changed during verification; retry".into());
        }
        let mut authority = state.authority.clone();
        authority.selected_generation = manifest.generation.clone();
        authority.last_verified_unix_ms = now_ms();
        authority.cached_manifest = Some(manifest.clone());
        self.reader.update(&authority, true);
        // REQ-PAP-346 / DET-PAP-341 (issue #1700): materialize has made every
        // pending path equal the verified generation, so the discarded
        // request's expected state is forgotten before the audit barrier. A
        // native event for the restore itself then meets no stale
        // expectation, and reconcile still refuses real outside bytes.
        self.journal
            .acknowledge(&pending)
            .map_err(|e| e.to_string())?;
        self.journal.finish_audit().map_err(|e| e.to_string())?;
        if let Err(error) = write_json_atomic(&self.support.join(AUTHORITY_FILE), &authority) {
            self.journal.begin_audit().map_err(|e| e.to_string())?;
            return Err(error.to_string());
        }
        state.authority = authority;
        state.repaired_entries += repaired;
        state.quarantined_entries += quarantined;
        state.read_only = head.lease.device_id != state.authority.device_id
            && head.lease.expires_unix_ms > now_ms();
        state.unavailable_error = None;
        Ok(status_for(&state))
    }

    /// REQ-PAP-295: stage, verify and select a user-chosen folder with the
    /// same verify-before-switch boundary as first-time initialization.
    pub fn migrate_to_folder(&self, folder: &Path) -> Result<LibraryStatus, String> {
        self.migrate_to_package(&folder.join(PACKAGE_NAME), "custom")
    }

    fn migrate_to_package(
        &self,
        package: &Path,
        location_kind: &str,
    ) -> Result<LibraryStatus, String> {
        // REQ-PAP-346 / DET-PAP-341: the cache may be partial. Settle enrolled
        // writes, then move the authenticated source, never a cache inventory.
        if self.status().read_only {
            return Err("Take over this library or restore its location before moving it.".into());
        }
        // REQ-PAP-291 / DET-PAP-287: classify before any inventory or write.
        if let Ok(proposed) = validate_absolute_package(package) {
            if proposed != self.lock_state()?.authority.package {
                match discovery::classify_destination(&proposed, &self.cache, &self.support)? {
                    discovery::Destination::Empty => {}
                    discovery::Destination::Occupied(summary) => {
                        return Err(occupied_error(&summary))
                    }
                    discovery::Destination::OwnResume => {
                        let manifest = discovery::shallow_head(&proposed)?;
                        return Err(occupied_error(&discovery::summarize(
                            &proposed,
                            &manifest,
                            &self.cache,
                            &self.support,
                        )?));
                    }
                }
            }
        }
        self.commit()?;
        let _local_io = self.journal.lock_io().map_err(|e| e.to_string())?;
        self.journal
            .ensure_closed_writers()
            .map_err(|e| e.to_string())?;
        let mut state = self.lock_state()?;
        let proposed = validate_absolute_package(package)?;
        if proposed == state.authority.package {
            return Ok(status_for(&state));
        }
        let target = validate_destination_package(
            &proposed,
            &self.cache,
            &self.support,
            Some(&state.authority.package),
        )?;
        indexed::validate_head_selection(&state.authority.package, &state.authority)?;
        let source = verified_head(
            &state.authority.package,
            Some(&state.authority.library_id),
            Some(&state.authority.signer_public_key),
        )?;
        if let Some(previous) = &state.authority.cached_manifest {
            indexed::validate_selection(&state.authority.package, previous, &source)?;
        }
        if source.generation != state.authority.selected_generation
            || source.lease.device_id != state.authority.device_id
        {
            return Err(
                "the selected source changed; retry Storage before moving the library".into(),
            );
        }
        materialize(
            &self.cache,
            &self.support,
            &state.authority.package,
            &source,
        )?;
        verify_cache_exact(&self.cache, &source)?;
        initialize_package(&target, &state.authority.library_id)?;
        let lease = Lease {
            device_id: state.authority.device_id.clone(),
            device_name: state.authority.device_name.clone(),
            epoch: state.authority.lease_epoch,
            expires_unix_ms: lease_expiry(),
        };
        let signing_key = library_signing_key(&self.support)?;
        let published = match publish_first(
            &self.cache,
            &target,
            &state.authority.library_id,
            &lease,
            &signing_key,
        ) {
            Ok(published) => published,
            Err(FirstPublish::HeadExists) => {
                let manifest = discovery::shallow_head(&target)?;
                return Err(occupied_error(&discovery::summarize(
                    &target,
                    &manifest,
                    &self.cache,
                    &self.support,
                )?));
            }
            Err(FirstPublish::Failed(error)) => return Err(error),
        };
        let reopened = verified_head(
            &target,
            Some(&state.authority.library_id),
            Some(&state.authority.signer_public_key),
        )?;
        if reopened.generation != published.generation {
            return Err("custom library destination did not reopen as the published head".into());
        }
        let notice_created = ensure_storage_notice_and_protect(&target)?;
        let prior = state.authority.clone();
        state.authority.package = target;
        state.authority.location_kind = location_kind.into();
        state.authority.selected_generation = reopened.generation.clone();
        state.authority.last_verified_unix_ms = now_ms();
        state.authority.cached_manifest = Some(reopened);
        state.unavailable_error = None;
        progress::phase("selecting");
        if let Err(error) = write_json_atomic(&self.support.join(AUTHORITY_FILE), &state.authority)
        {
            let failed_target = state.authority.package.clone();
            state.authority = prior;
            if notice_created {
                let _ = remove_storage_notice(&failed_target);
            }
            return Err(format!(
                "cannot switch protected library authority: {error}"
            ));
        }
        let former_package = prior.package.clone();
        let cleanup = remove_managed_location(&former_package)
            .and_then(|_| remove_obsolete_recoveries(&self.support, &state.authority.library_id));
        let mut status = status_for(&state);
        if let Err(error) = cleanup {
            status.error = Some(error);
        }
        Ok(status)
    }

    fn return_to_local(&self) -> Result<PathBuf, String> {
        let state = self.lock_state()?;
        if state.read_only {
            return Err(
                "Take over this library or restore its location before moving it back to this Mac."
                    .into(),
            );
        }
        indexed::validate_head_selection(&state.authority.package, &state.authority)?;
        let manifest = verified_head(
            &state.authority.package,
            Some(&state.authority.library_id),
            Some(&state.authority.signer_public_key),
        )?;
        if let Some(previous) = &state.authority.cached_manifest {
            indexed::validate_selection(&state.authority.package, previous, &manifest)?;
        }
        protect_package(&state.authority.package)
            .map_err(|error| format!("cannot protect the verified library package: {error}"))?;
        materialize(
            &self.cache,
            &self.support,
            &state.authority.package,
            &manifest,
        )?;
        verify_cache_exact(&self.cache, &manifest)?;
        let former_package = state.authority.package.clone();
        progress::phase("selecting");
        remove_authority_for_local(&self.support, &state.authority)?;
        Ok(former_package)
    }

    pub fn take_over(&self) -> Result<LibraryStatus, String> {
        let mut state = self.lock_state()?;
        let package = state.authority.package.clone();
        indexed::validate_head_selection(&package, &state.authority)?;
        let current: Head = read_json(&package.join("HEAD"))
            .map_err(|e| format!("cannot read writer lease: {e}"))?;
        let manifest =
            verified_generation(&package, &current.library_id, &current.generation, None)?;
        if current.schema != manifest.schema || current.lease != manifest.lease {
            return Err("writer HEAD does not match its authenticated generation".into());
        }
        if let Some(previous) = &state.authority.cached_manifest {
            indexed::validate_selection(&package, previous, &manifest)?;
        }
        if manifest.schema == INDEX_SCHEMA
            && manifest.generation != state.authority.selected_generation
        {
            // DET-PAP-291: never take over from a working library older than
            // HEAD; load the newest library first.
            let message = record_reload(&self.support, &manifest.lease.device_name);
            return Err(format!("{LIBRARY_MOVED_ON_PREFIX}{message}"));
        }
        let next_lease = Lease {
            device_id: state.authority.device_id.clone(),
            device_name: state.authority.device_name.clone(),
            epoch: current.lease.epoch.saturating_add(1),
            expires_unix_ms: lease_expiry(),
        };
        let signing_key = library_signing_key(&self.support)?;
        let signer = signer_id(&signing_key.verifying_key());
        // DET-PAP-291: an indexed library's takeover publishes a child of the
        // foreign generation with the same authenticated index and only the
        // new lease, so a partial working cache can never drop entries.
        let published = if manifest.schema == INDEX_SCHEMA {
            publish_lease_child(&package, &manifest, &next_lease, &signing_key)?
        } else {
            publish(
                &self.cache,
                &package,
                &current.library_id,
                Some(&manifest.generation),
                &next_lease,
                &signing_key,
            )?
        };
        let reopened = verified_head(&package, Some(&current.library_id), Some(&signer))?;
        if reopened.generation != published.generation || reopened.lease != next_lease {
            return Err("writer takeover lost a concurrent ownership change".into());
        }
        state.authority.lease_epoch = next_lease.epoch;
        state.authority.selected_generation = reopened.generation.clone();
        state.authority.signer_public_key = signer;
        state.authority.last_verified_unix_ms = now_ms();
        state.authority.cached_manifest = Some(reopened);
        state.read_only = false;
        state.unavailable_error = None;
        state.arriving = None;
        write_json_atomic(&self.support.join(AUTHORITY_FILE), &state.authority)
            .map_err(|e| e.to_string())?;
        Ok(status_for(&state))
    }

    pub fn package_path(&self) -> Result<PathBuf, String> {
        self.status_snapshot
            .read()
            .map(|status| PathBuf::from(&status.display_location))
            .map_err(|_| "library publisher lock is poisoned".into())
    }

    pub fn status(&self) -> LibraryStatus {
        match self.status_snapshot.read() {
            Ok(status) => status.clone(),
            Err(_) => LibraryStatus {
                backend: "Papyrus iCloud".into(),
                display_location: "Unavailable protected library".into(),
                library_id: String::new(),
                generation: String::new(),
                last_verified_unix_ms: 0,
                state: "failed".into(),
                repaired_entries: 0,
                quarantined_entries: 0,
                writer_device: String::new(),
                lease_epoch: 0,
                read_only: true,
                error: Some("the protected library status is unavailable".into()),
                move_progress: None,
                verification_progress: None,
            },
        }
    }

    #[cfg(test)]
    pub(crate) fn has_pending_changes(&self) -> bool {
        self.journal
            .snapshot()
            .map(|pending| !pending.is_empty())
            .unwrap_or(true)
    }

    #[cfg(test)]
    pub(crate) fn force_read_only_for_test(&self) {
        let mut state = self.state.lock().unwrap();
        state.read_only = true;
        if let Ok(mut status) = self.status_snapshot.write() {
            status.read_only = true;
        }
    }

    pub fn permits_mutation(&self) -> bool {
        self.status_snapshot
            .read()
            .map(|status| !status.read_only)
            .unwrap_or(false)
    }
}

fn status_for(state: &MutableState) -> LibraryStatus {
    LibraryStatus {
        backend: if state.authority.location_kind == "custom" {
            "Chosen folder"
        } else {
            "Papyrus iCloud"
        }
        .into(),
        display_location: state.authority.package.display().to_string(),
        library_id: state.authority.library_id.clone(),
        generation: state.authority.selected_generation.clone(),
        last_verified_unix_ms: state.authority.last_verified_unix_ms,
        state: if state.unavailable_error.is_some() {
            "unavailable"
        } else if state.arriving.is_some() {
            "arriving"
        } else if state.repaired_entries > 0 {
            "repaired"
        } else {
            "protected"
        }
        .into(),
        repaired_entries: state.repaired_entries,
        quarantined_entries: state.quarantined_entries,
        writer_device: state
            .authority
            .cached_manifest
            .as_ref()
            .map(|manifest| manifest.lease.device_name.clone())
            .unwrap_or_default(),
        lease_epoch: state
            .authority
            .cached_manifest
            .as_ref()
            .map(|manifest| manifest.lease.epoch)
            .unwrap_or(state.authority.lease_epoch),
        read_only: state.read_only,
        error: state
            .unavailable_error
            .clone()
            .or_else(|| state.arriving.clone()),
        move_progress: None,
        verification_progress: None,
    }
}

fn validate_destination(
    folder: &Path,
    cache: &Path,
    support: &Path,
    current: Option<&Path>,
) -> Result<PathBuf, String> {
    if !folder.is_absolute() {
        return Err("the chosen library folder must be absolute".into());
    }
    let folder = folder
        .canonicalize()
        .map_err(|e| format!("cannot use the chosen folder: {e}"))?;
    let cache = cache.canonicalize().unwrap_or_else(|_| cache.to_path_buf());
    let support = support
        .canonicalize()
        .unwrap_or_else(|_| support.to_path_buf());
    if folder.starts_with(&cache)
        || cache.starts_with(&folder)
        || folder.starts_with(&support)
        || support.starts_with(&folder)
        || current.is_some_and(|path| {
            let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            folder.starts_with(&path) || path.starts_with(&folder)
        })
    {
        return Err("the chosen folder cannot contain, or be inside, the current library or its working cache".into());
    }
    if !test_destination_override(&folder) {
        if let Some(reason) = unsafe_destination_reason(&folder) {
            return Err(format!(
                "the chosen folder is not a safe durable library location: {reason}"
            ));
        }
        if !destination_is_local(&folder)? {
            return Err(
                "the chosen folder is not a safe durable library location: network filesystems are unsupported"
                    .into(),
            );
        }
    }
    let probe = folder.join(format!(".papyrus-location-probe-{}", random_id()?));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("the chosen folder is not writable: {e}"))?;
    file.write_all(b"Papyrus location check")
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    fs::remove_file(&probe).map_err(|e| e.to_string())?;
    let mut durable = Vec::new();
    collect_files_quietly(&cache, &cache, &mut durable)?;
    let needed = durable.iter().try_fold(0u64, |total, relative| {
        fs::metadata(cache.join(relative))
            .map(|metadata| total.saturating_add(metadata.len()))
            .map_err(|e| format!("cannot measure durable library data: {e}"))
    })?;
    crate::space::require(
        &folder,
        crate::space::SpaceNeed {
            needed: needed.saturating_add(needed / 10).saturating_add(1_048_576),
            purpose: "the protected Papyrus library",
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(folder)
}

fn validate_destination_package(
    package: &Path,
    cache: &Path,
    support: &Path,
    current: Option<&Path>,
) -> Result<PathBuf, String> {
    let package = validate_absolute_package(package)?;
    // A recorded legacy basename is not a new destination. A development
    // support-scoped name is the destination and must not be rewritten onto
    // the shipping package that may already occupy the same parent.
    let basename = package
        .file_name()
        .ok_or_else(|| "the library package has no name".to_string())?;
    let destination_name = if basename == std::ffi::OsStr::new(LEGACY_PACKAGE_NAME) {
        std::ffi::OsStr::new(PACKAGE_NAME)
    } else {
        basename
    };
    let folder = package
        .parent()
        .ok_or_else(|| "the library package has no parent folder".to_string())?;
    let folder = validate_destination(folder, cache, support, current)?;
    Ok(folder.join(destination_name))
}

fn unsafe_destination_reason(folder: &Path) -> Option<&'static str> {
    let temporary = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    if folder.starts_with(&temporary)
        || folder.starts_with("/tmp")
        || folder.starts_with("/private/tmp")
        || folder.starts_with("/var/tmp")
    {
        return Some("temporary folders are unsupported");
    }
    for root in [
        "/System",
        "/Library",
        "/bin",
        "/sbin",
        "/usr",
        "/private/var",
        "/var",
        "/etc",
        "/dev",
        "/proc",
    ] {
        if folder.starts_with(root) {
            return Some("system folders are unsupported");
        }
    }
    for component in folder.components() {
        let Component::Normal(value) = component else {
            continue;
        };
        let name = value.to_string_lossy().to_lowercase();
        if name.ends_with(".app") {
            return Some("application bundles are unsupported");
        }
        if name.ends_with(".papyruslibrary") {
            return Some("a library package or its contents cannot be selected");
        }
        if matches!(name.as_str(), "cache" | "caches" | ".cache") {
            return Some("cache folders are unsupported");
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn destination_is_local(folder: &Path) -> Result<bool, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(folder.as_os_str().as_bytes())
        .map_err(|_| "the chosen folder path contains a zero byte")?;
    let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut stats) } != 0 {
        return Err(format!(
            "cannot inspect the chosen folder filesystem: {}",
            io::Error::last_os_error()
        ));
    }
    Ok((stats.f_flags as u64 & libc::MNT_LOCAL as u64) != 0)
}

#[cfg(not(target_os = "macos"))]
fn destination_is_local(_folder: &Path) -> Result<bool, String> {
    Ok(true)
}

#[cfg(any(test, debug_assertions, feature = "development-build"))]
fn test_destination_override(folder: &Path) -> bool {
    std::env::var_os("PAPYRUS_TEST_STORAGE_ROOT")
        .map(PathBuf::from)
        .and_then(|root| root.canonicalize().ok())
        .is_some_and(|root| folder.starts_with(root))
}

#[cfg(test)]
fn test_automatic_protected_library() -> bool {
    std::env::var_os("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY").as_deref()
        != Some(std::ffi::OsStr::new("0"))
}

#[cfg(all(not(test), any(debug_assertions, feature = "development-build")))]
fn test_automatic_protected_library() -> bool {
    std::env::var_os("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY").as_deref()
        == Some(std::ffi::OsStr::new("1"))
}

#[cfg(not(any(test, debug_assertions, feature = "development-build")))]
fn test_automatic_protected_library() -> bool {
    false
}

#[cfg(not(any(test, debug_assertions, feature = "development-build")))]
fn test_destination_override(_folder: &Path) -> bool {
    false
}

fn initialize_package(package: &Path, library_id: &str) -> Result<(), String> {
    if package.exists()
        && fs::read_dir(package)
            .map_err(|e| e.to_string())?
            .next()
            .is_some()
    {
        return Err(
            "the proposed Papyrus iCloud package is not empty and has no valid head".into(),
        );
    }
    for child in [
        package.to_path_buf(),
        package.join("objects"),
        package.join("generations"),
    ] {
        fs::create_dir_all(&child)
            .map_err(|error| format!("cannot create {}: {error}", child.display()))?;
        owner_directory(&child).map_err(|error| error.to_string())?;
    }
    let metadata = serde_json::json!({"schema": PACKAGE_SCHEMA, "library_id": library_id});
    write_json_atomic(&package.join("library.json"), &metadata).map_err(|e| e.to_string())?;
    protect_package(package)
        .map_err(|error| format!("cannot protect the initialized library package: {error}"))
}

/// Preserve one complete authenticated generation on the Mac before the
/// cloud package can become authoritative. The stable destination makes a
/// retry idempotent; a conflicting or damaged recovery is never overwritten.
fn retain_local_recovery(
    support: &Path,
    package: &Path,
    manifest: &Manifest,
) -> Result<(), String> {
    let recovery_root = support.join("Library Recovery");
    fs::create_dir_all(&recovery_root)
        .map_err(|error| format!("cannot create local recovery directory: {error}"))?;
    owner_directory(&recovery_root).map_err(|error| error.to_string())?;
    let stable_target =
        recovery_root.join(format!("Verified-{}.papyruslibrary", manifest.library_id));
    let target = if stable_target.exists() {
        let existing = verified_head(
            &stable_target,
            Some(&manifest.library_id),
            Some(&manifest.signer_public_key),
        )
        .map_err(|error| format!("existing local recovery is not verified: {error}"))?;
        if existing.generation == manifest.generation {
            return Ok(());
        }
        recovery_root.join(format!(
            "Verified-{}-{}.papyruslibrary",
            manifest.library_id, manifest.generation
        ))
    } else {
        stable_target
    };
    if target.exists() {
        let existing = verified_head(
            &target,
            Some(&manifest.library_id),
            Some(&manifest.signer_public_key),
        )
        .map_err(|error| {
            format!("existing generational local recovery is not verified: {error}")
        })?;
        if existing.generation != manifest.generation {
            return Err("generational local recovery names an unexpected generation".into());
        }
        return Ok(());
    }

    let staging = recovery_root.join(format!(".papyrus-recovery-{}.tmp", random_id()?));
    initialize_package(&staging, &manifest.library_id)?;
    let entries = manifest_entries(package, manifest, None)?;
    // DET-PAP-341 (issue #1308): copy retention reports its own count.
    progress::begin("verifying", entries.len());
    for entry in &entries {
        copy_atomic(
            &package.join("objects").join(&entry.sha256),
            &staging.join("objects").join(&entry.sha256),
        )
        .map_err(|error| format!("cannot retain recovery object {}: {error}", entry.sha256))?;
        progress::advance_by(1);
    }
    if manifest.schema == INDEX_SCHEMA {
        let ephemeral = ephemeral_index_cache(Some(&recovery_root))?;
        let mut index = index_store::IndexStore::new(package, ephemeral.path())?;
        path_index::PathIndex::new(&mut index).entries(manifest.index_root.as_deref())?;
        for (digest, source) in &index.visited {
            copy_atomic(source, &staging.join("index").join(digest)).map_err(|e| e.to_string())?;
        }
    }
    copy_atomic(
        &package
            .join("generations")
            .join(format!("{}.json", manifest.generation)),
        &staging
            .join("generations")
            .join(format!("{}.json", manifest.generation)),
    )
    .map_err(|error| format!("cannot retain recovery manifest: {error}"))?;
    copy_atomic(&package.join("HEAD"), &staging.join("HEAD"))
        .map_err(|error| format!("cannot retain recovery head: {error}"))?;
    let recovered = verified_head(
        &staging,
        Some(&manifest.library_id),
        Some(&manifest.signer_public_key),
    )?;
    if recovered.generation != manifest.generation {
        return Err("local recovery reopened at a different generation".into());
    }
    protect_package(&staging)
        .map_err(|error| format!("cannot protect local recovery package: {error}"))?;
    fs::rename(&staging, &target)
        .map_err(|error| format!("cannot publish local recovery package: {error}"))?;
    sync_directory(&recovery_root).map_err(|error| error.to_string())?;
    Ok(())
}

/// Resume the only pre-authority state that is safe to identify without a
/// journal: a package initialized by Papyrus whose HEAD was not yet published.
/// Immutable orphan objects/manifests may remain from the interrupted attempt;
/// the resumed inventory verifies/reuses matching objects and publishes a new
/// complete signed generation before authority can switch.
fn resume_or_initialize_package(
    package: &Path,
    proposed_library_id: &str,
) -> Result<String, String> {
    let populated = package.exists()
        && fs::read_dir(package)
            .map_err(|e| e.to_string())?
            .next()
            .is_some();
    if !populated {
        initialize_package(package, proposed_library_id)?;
        return Ok(proposed_library_id.to_string());
    }
    if package.join("HEAD").exists() {
        return Err("an existing protected package head must be adopted, not resumed".into());
    }
    let metadata: serde_json::Value = read_json(&package.join("library.json"))
        .map_err(|e| format!("cannot resume interrupted library migration: {e}"))?;
    let schema = metadata.get("schema").and_then(serde_json::Value::as_u64);
    let library_id = metadata
        .get("library_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or("interrupted library migration has no valid library identity")?;
    if schema != Some(PACKAGE_SCHEMA.into()) {
        return Err("interrupted library migration has an unsupported package schema".into());
    }
    for required in [package.join("objects"), package.join("generations")] {
        if !required.is_dir() {
            return Err(format!(
                "interrupted library migration is missing {}",
                required.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }
    for child in fs::read_dir(package).map_err(|e| e.to_string())? {
        let name = child
            .map_err(|e| e.to_string())?
            .file_name()
            .to_string_lossy()
            .into_owned();
        if !matches!(
            name.as_str(),
            "library.json" | "objects" | "generations" | "index"
        ) {
            return Err(format!(
                "interrupted library migration contains an unexpected package entry: {name}"
            ));
        }
    }
    Ok(library_id.to_string())
}

pub(super) fn is_valid_library_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

pub(super) fn is_valid_generation_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_head_ids(head: &Head) -> Result<(), String> {
    if !is_valid_library_id(&head.library_id) || !is_valid_generation_id(&head.generation) {
        return Err("protected library head contains an invalid identifier".into());
    }
    Ok(())
}

fn validate_manifest_ids(manifest: &Manifest) -> Result<(), String> {
    if !is_valid_library_id(&manifest.library_id)
        || !is_valid_generation_id(&manifest.generation)
        || !manifest
            .parent
            .as_deref()
            .is_none_or(is_valid_generation_id)
        || !manifest
            .index_root
            .as_deref()
            .is_none_or(path_index::valid_digest)
        || !manifest
            .entries
            .iter()
            .all(|entry| path_index::valid_digest(&entry.sha256))
    {
        return Err("protected library manifest contains an invalid identifier or digest".into());
    }
    Ok(())
}

pub(super) struct EphemeralIndexDir(PathBuf);

impl EphemeralIndexDir {
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for EphemeralIndexDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn ephemeral_index_cache(parent: Option<&Path>) -> Result<EphemeralIndexDir, String> {
    use ring::rand::{SecureRandom, SystemRandom};

    let base = match parent {
        Some(root) => {
            fs::create_dir_all(root).map_err(|e| e.to_string())?;
            root.to_path_buf()
        }
        None => std::env::temp_dir(),
    };
    let rng = SystemRandom::new();
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    for _ in 0..32 {
        let mut bytes = [0u8; 16];
        rng.fill(&mut bytes)
            .map_err(|_| "cannot gather entropy for ephemeral index directory".to_string())?;
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let candidate = base.join(format!(".papyrus-index-{suffix}"));
        match builder.create(&candidate) {
            Ok(()) => {
                owner_directory(&candidate).map_err(|e| e.to_string())?;
                return Ok(EphemeralIndexDir(candidate));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("could not allocate a unique ephemeral index directory".into())
}

fn index_cache(cache: &Path, library_id: &str) -> Result<PathBuf, String> {
    if !is_valid_library_id(library_id) {
        return Err("protected library identity is invalid".into());
    }
    Ok(cache.join(".papyrus-index").join(library_id))
}

fn directory_entry(path: &Path) -> Result<Entry, String> {
    Ok(Entry {
        path: normalized_relative(path)?,
        role: "directory".into(),
        length: 0,
        sha256: path_index::bytes_digest(b""),
    })
}

fn manifest_entries(
    package: &Path,
    manifest: &Manifest,
    cache: Option<&Path>,
) -> Result<Vec<Entry>, String> {
    Ok(manifest_entries_with_directories(package, manifest, cache)?
        .into_iter()
        .filter(|entry| entry.role != "directory")
        .collect())
}

fn manifest_entries_with_directories(
    package: &Path,
    manifest: &Manifest,
    cache: Option<&Path>,
) -> Result<Vec<Entry>, String> {
    if manifest.schema == PACKAGE_SCHEMA {
        return Ok(manifest.entries.clone());
    }
    if manifest.schema != INDEX_SCHEMA || !manifest.entries.is_empty() {
        return Err("indexed generation has an unsupported or inconsistent shape".into());
    }
    validate_manifest_ids(manifest)?;
    let _ephemeral;
    let local = match cache {
        Some(cache) => index_cache(cache, &manifest.library_id)?,
        None => {
            _ephemeral = ephemeral_index_cache(None)?;
            _ephemeral.path().to_path_buf()
        }
    };
    let mut store = index_store::IndexStore::new(package, &local)?;
    path_index::PathIndex::new(&mut store).entries(manifest.index_root.as_deref())
}

fn publish(
    cache: &Path,
    package: &Path,
    library_id: &str,
    parent: Option<&str>,
    lease: &Lease,
    signing_key: &SigningKey,
) -> Result<Manifest, String> {
    publish_with(
        cache,
        package,
        library_id,
        parent,
        lease,
        signing_key,
        false,
    )
    .map_err(|error| match error {
        FirstPublish::HeadExists => "a library head appeared during publication".into(),
        FirstPublish::Failed(error) => error,
    })
}

#[derive(Debug)]
enum FirstPublish {
    /// Another HEAD appeared before the create-only write (DET-PAP-287).
    HeadExists,
    Failed(String),
}

impl From<String> for FirstPublish {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

/// DET-PAP-287: publish the first generation of a new package with a
/// create-only HEAD write.
fn publish_first(
    cache: &Path,
    package: &Path,
    library_id: &str,
    lease: &Lease,
    signing_key: &SigningKey,
) -> Result<Manifest, FirstPublish> {
    publish_with(cache, package, library_id, None, lease, signing_key, true)
}

/// Create HEAD only if it does not exist. With the native coordinator this is
/// its `create` operation (exit status 3 when HEAD exists, checked inside the
/// coordinated write). Without one (tests, a bare server, a local folder) a
/// complete temporary file is hard-linked to HEAD, which fails atomically when
/// HEAD exists.
fn create_head(package: &Path, head: &Head) -> Result<(), FirstPublish> {
    #[cfg(test)]
    BEFORE_FIRST_HEAD.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
    let target = package.join("HEAD");
    if cloud_path(&target) {
        let temporary = transfer_temporary().map_err(|e| e.to_string())?;
        let result = (|| {
            write_json_atomic(&temporary, head).map_err(|e| e.to_string())?;
            match discovery::coordinator_run("create", &[&temporary, &target]) {
                Some(Ok((0, _))) => Ok(()),
                Some(Ok((3, _))) => Err(FirstPublish::HeadExists),
                Some(Ok((code, _))) => Err(FirstPublish::Failed(format!(
                    "Storage coordination failed during create ({code})."
                ))),
                Some(Err(error)) => Err(FirstPublish::Failed(error.to_string())),
                None => Err(FirstPublish::Failed("storage coordinator missing".into())),
            }
        })();
        let _ = fs::remove_file(temporary);
        result?;
    } else {
        let temporary = package.join(format!(".papyrus-head-{}.tmp", random_id()?));
        let result = (|| {
            write_json_atomic(&temporary, head).map_err(|e| e.to_string())?;
            match fs::hard_link(&temporary, &target) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    Err(FirstPublish::HeadExists)
                }
                Err(error) => Err(FirstPublish::Failed(format!(
                    "cannot publish protected library head: {error}"
                ))),
            }
        })();
        let _ = fs::remove_file(&temporary);
        result?;
        sync_directory(package).map_err(|e| e.to_string())?;
    }
    hide_package(package).map_err(|error| {
        FirstPublish::Failed(format!("cannot protect the library package: {error}"))
    })
}

fn publish_with(
    cache: &Path,
    package: &Path,
    library_id: &str,
    parent: Option<&str>,
    lease: &Lease,
    signing_key: &SigningKey,
    create_only: bool,
) -> Result<Manifest, FirstPublish> {
    let entries = inventory(cache, package)?;
    let object_digests = entries
        .iter()
        .filter(|entry| entry.role != "directory")
        .map(|entry| entry.sha256.clone())
        .collect::<BTreeSet<_>>();
    let local_cache = index_cache(cache, library_id)?;
    let mut index = index_store::IndexStore::new(package, &local_cache)?;
    let mut complete = BTreeMap::new();
    for entry in entries {
        for parent in Path::new(&entry.path)
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            let directory = directory_entry(parent)?;
            complete.insert(directory.path.clone(), directory);
        }
        complete.insert(entry.path.clone(), entry);
    }
    let index_root =
        path_index::PathIndex::new(&mut index).build(complete.into_values().collect())?;
    let staged = index.staged.values().cloned().collect::<Vec<_>>();
    progress::begin("verifying", staged.len() + object_digests.len());
    index_store::publish_batch(&staged, &local_cache)?;
    for digest in &object_digests {
        protect_immutable_file(&package.join("objects").join(digest))
            .map_err(|error| format!("cannot protect a published library object: {error}"))?;
        progress::advance_by(1);
    }
    let generation = random_id()?;
    let mut manifest = Manifest {
        schema: INDEX_SCHEMA,
        library_id: library_id.to_string(),
        generation: generation.clone(),
        parent: parent.map(str::to_string),
        created_unix_ms: now_ms(),
        lease: lease.clone(),
        entries: Vec::new(),
        index_root,
        signer_public_key: signer_id(&signing_key.verifying_key()),
        signature: String::new(),
    };
    manifest.signature =
        URL_SAFE_NO_PAD.encode(signing_key.sign(&unsigned_manifest(&manifest)?).to_bytes());
    write_json_atomic(
        &package
            .join("generations")
            .join(format!("{generation}.json")),
        &manifest,
    )
    .map_err(|error| format!("cannot publish generation manifest: {error}"))?;
    // DET-PAP-288: immutable bytes and the stable package presentation are
    // protected before HEAD can select the generation. A protection failure
    // therefore leaves only safe orphan artifacts and cannot advance truth.
    protect_immutable_file(
        &package
            .join("generations")
            .join(format!("{generation}.json")),
    )
    .and_then(|_| protect_package_shell(package))
    .map_err(|error| format!("cannot protect the published generation: {error}"))?;
    let head = Head {
        schema: INDEX_SCHEMA,
        library_id: library_id.to_string(),
        generation,
        lease: lease.clone(),
    };
    if create_only {
        create_head(package, &head)?;
    } else {
        publish_head(package, &head)
            .map_err(|error| format!("cannot publish protected library head: {error}"))?;
    }
    Ok(manifest)
}

/// DET-PAP-291: a takeover generation that reuses the parent's authenticated
/// index and objects and changes only the lease.
fn publish_lease_child(
    package: &Path,
    parent: &Manifest,
    lease: &Lease,
    signing_key: &SigningKey,
) -> Result<Manifest, String> {
    let mut manifest = Manifest {
        schema: INDEX_SCHEMA,
        library_id: parent.library_id.clone(),
        generation: random_id()?,
        parent: Some(parent.generation.clone()),
        created_unix_ms: now_ms(),
        lease: lease.clone(),
        entries: Vec::new(),
        index_root: parent.index_root.clone(),
        signer_public_key: signer_id(&signing_key.verifying_key()),
        signature: String::new(),
    };
    manifest.signature =
        URL_SAFE_NO_PAD.encode(signing_key.sign(&unsigned_manifest(&manifest)?).to_bytes());
    let path = package
        .join("generations")
        .join(format!("{}.json", manifest.generation));
    write_json_atomic(&path, &manifest)
        .map_err(|error| format!("cannot publish generation manifest: {error}"))?;
    protect_immutable_file(&path)
        .and_then(|_| protect_package_shell(package))
        .map_err(|error| format!("cannot protect the published generation: {error}"))?;
    let latest: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
    if latest.generation != parent.generation || latest.lease != parent.lease {
        return Err("writer takeover lost a concurrent ownership change".into());
    }
    publish_head(
        package,
        &Head {
            schema: INDEX_SCHEMA,
            library_id: manifest.library_id.clone(),
            generation: manifest.generation.clone(),
            lease: lease.clone(),
        },
    )
    .map_err(|error| format!("cannot publish protected library head: {error}"))?;
    Ok(manifest)
}

/// Record a `reload` request so the next start loads the newest library, and
/// return the localized refusal naming the computer that moved it on.
fn record_reload(support: &Path, computer: &str) -> String {
    if let Ok(request) = discovery::new_request("reload", "library-moved-on") {
        let _ = discovery::write_request(support, &request);
    }
    format!("{computer} changed this library since this Mac last saved. Papyrus is loading the newest library.")
}

/// DET-PAP-290 / DET-PAP-364: materialize a verified generation into a fresh,
/// empty staging cache. Nothing is quarantined: the directory is new.
fn materialize_fresh(
    staging: &Path,
    package: &Path,
    manifest: &Manifest,
    startup_stage: Option<&str>,
) -> Result<(), String> {
    if staging.exists() {
        return Err("the staging library already exists".into());
    }
    fs::create_dir_all(staging).map_err(|e| format!("cannot create the staging library: {e}"))?;
    owner_directory(staging).map_err(|e| e.to_string())?;
    let entries = manifest_entries_with_directories(package, manifest, Some(staging))?;
    for entry in entries.iter().filter(|entry| entry.role == "directory") {
        fs::create_dir_all(staging.join(&entry.path)).map_err(|e| e.to_string())?;
    }
    let mut transfers = BTreeMap::<String, Vec<&Entry>>::new();
    for entry in entries
        .iter()
        .filter(|entry| entry.role != "directory" && !plugin_runtime_path(Path::new(&entry.path)))
    {
        transfers
            .entry(entry.sha256.clone())
            .or_default()
            .push(entry);
    }
    let total = transfers.len();
    progress::plan(total);
    if let Some(stage) = startup_stage {
        startup::report(stage, Some(0), Some(total));
    }
    for (done, entries) in transfers.into_values().enumerate() {
        let first = entries[0];
        indexed::restore_entry(staging, package, first)?;
        for entry in &entries[1..] {
            let destination = staging.join(&entry.path);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            copy_atomic(&staging.join(&first.path), &destination).map_err(|e| e.to_string())?;
        }
        progress::completed();
        if let Some(stage) = startup_stage {
            startup::report(stage, Some(done + 1), Some(total));
        }
    }
    Ok(())
}

fn publish_head(package: &Path, head: &Head) -> io::Result<()> {
    write_json_atomic(&package.join("HEAD"), head)?;
    // REQ-PAP-292 / DET-PAP-288: iCloud File Provider may clear directory
    // flags while committing the final child write. Reassert and verify the
    // stable package presentation after HEAD is durable.
    hide_package(package)
}

fn inventory(cache: &Path, package: &Path) -> Result<Vec<Entry>, String> {
    let mut paths = Vec::new();
    collect_inventory_paths(cache, cache, &mut paths)?;
    progress::flush_seen();
    paths.sort();
    let file_count = paths
        .iter()
        .filter(|relative| cache.join(relative).is_file())
        .count();
    progress::begin("planning", file_count);
    let mut seen = BTreeSet::new();
    let mut entries = Vec::with_capacity(paths.len());
    let mut objects = BTreeMap::new();
    for relative in paths {
        let text = normalized_relative(&relative)?;
        let folded = text.to_lowercase();
        if !seen.insert(folded) {
            return Err(format!(
                "two durable paths collide after normalization: {text}"
            ));
        }
        let source = cache.join(&relative);
        let metadata =
            fs::symlink_metadata(&source).map_err(|e| format!("cannot inspect {text}: {e}"))?;
        if metadata.is_dir() {
            entries.push(directory_entry(&relative)?);
            continue;
        }
        if !metadata.file_type().is_file() {
            return Err(format!("durable entry is not a regular file: {text}"));
        }
        let (digest, length) =
            digest_file(&source).map_err(|e| format!("cannot hash {text}: {e}"))?;
        progress::advance_by(1);
        let object = package.join("objects").join(&digest);
        objects
            .entry(digest.clone())
            .or_insert((source, object, length));
        entries.push(Entry {
            path: text,
            role: role_for(&relative),
            length,
            sha256: digest,
        });
    }
    let mut transfers = Vec::new();
    for (digest, (source, object, length)) in objects {
        if object.exists() {
            let (stored_digest, stored_length) = digest_file(&object).map_err(|e| e.to_string())?;
            if stored_digest != digest || stored_length != length {
                return Err(format!("existing protected object {digest} is corrupt"));
            }
        } else {
            transfers.push((source, object, digest, length));
        }
    }
    progress::begin("copying", transfers.len());
    for (source, object, digest, length) in transfers {
        copy_atomic(&source, &object).map_err(|e| e.to_string())?;
        let verified = digest_file(&object).map_err(|e| e.to_string())?;
        if verified != (digest, length) {
            return Err("copied library object failed verification".into());
        }
        progress::advance_by(1);
    }
    Ok(entries)
}

fn collect_inventory_paths(
    root: &Path,
    directory: &Path,
    output: &mut Vec<PathBuf>,
) -> Result<(), String> {
    #[cfg(test)]
    count_work(|work| work.inventory += 1);
    if !directory.exists() {
        return Ok(());
    }
    for child in fs::read_dir(directory)
        .map_err(|error| format!("cannot inspect {}: {error}", directory.display()))?
    {
        let path = child.map_err(|error| error.to_string())?.path();
        let relative = path.strip_prefix(root).map_err(|error| error.to_string())?;
        if excluded(relative) {
            continue;
        }
        let metadata = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "symbolic link is not valid durable library data: {}",
                relative.display()
            ));
        }
        output.push(relative.to_path_buf());
        if metadata.is_file() {
            development_walk_delay();
            progress::seen(1);
        }
        if metadata.is_dir() {
            collect_inventory_paths(root, &path, output)?;
        } else if !metadata.is_file() {
            return Err(format!(
                "unsupported durable library entry: {}",
                relative.display()
            ));
        }
    }
    Ok(())
}

fn verified_head(
    package: &Path,
    expected_library: Option<&str>,
    expected_signer: Option<&str>,
) -> Result<Manifest, String> {
    verified_head_with_cache(package, expected_library, expected_signer, None)
}

fn verified_head_with_cache(
    package: &Path,
    expected_library: Option<&str>,
    expected_signer: Option<&str>,
    cache: Option<&Path>,
) -> Result<Manifest, String> {
    let head: Head = read_json(&package.join("HEAD"))
        .map_err(|error| format!("cannot read protected library head: {error}"))?;
    validate_head_ids(&head)?;
    if !matches!(head.schema, PACKAGE_SCHEMA | INDEX_SCHEMA) {
        return Err("protected library head has an unsupported or incomplete shape".into());
    }
    if expected_library.is_some_and(|expected| expected != head.library_id) {
        return Err("protected library identity does not match the recorded authority".into());
    }
    let manifest = verified_generation_with_cache(
        package,
        &head.library_id,
        &head.generation,
        expected_signer,
        cache,
    )?;
    if manifest.lease != head.lease {
        return Err("protected library head lease is not authenticated by its manifest".into());
    }
    Ok(manifest)
}

/// A different Mac necessarily owns a different local signing key. Adopt its
/// self-authenticated head only when a strictly higher lease epoch has a
/// complete immutable ancestry back to this Mac's previously trusted signed
/// generation. This keeps ordinary corruption and unrelated replacement
/// packages rejected while allowing explicit takeover to survive relaunch on
/// every participating Mac.
fn verified_head_for_authority(package: &Path, authority: &Authority) -> Result<Manifest, String> {
    match verified_head(
        package,
        Some(&authority.library_id),
        Some(&authority.signer_public_key),
    ) {
        Ok(manifest) => Ok(manifest),
        Err(original) => {
            let head = verified_head(package, Some(&authority.library_id), None)
                .map_err(|_| original.clone())?;
            if head.signer_public_key == authority.signer_public_key
                || head.lease.epoch <= authority.lease_epoch
            {
                return Err(original);
            }

            let mut current = head.clone();
            let mut guard = ancestry::CycleGuard::new(&head.generation);
            loop {
                let parent = current.parent.as_deref().ok_or(
                    "a higher-epoch protected head does not descend from the recorded generation",
                )?;
                if parent == authority.selected_generation {
                    let trusted = verified_generation(
                        package,
                        &authority.library_id,
                        parent,
                        Some(&authority.signer_public_key),
                    )?;
                    if trusted.lease.epoch >= head.lease.epoch {
                        return Err(
                            "protected writer-key rotation did not advance the lease epoch".into(),
                        );
                    }
                    return Ok(head);
                }
                guard.visit(parent)?;
                let ancestor = verified_generation(package, &authority.library_id, parent, None)?;
                if ancestor.lease.epoch > current.lease.epoch {
                    return Err(
                        "protected generation ancestry moves to an older lease epoch".into(),
                    );
                }
                current = ancestor;
            }
        }
    }
}

fn verified_generation(
    package: &Path,
    library_id: &str,
    generation: &str,
    expected_signer: Option<&str>,
) -> Result<Manifest, String> {
    verified_generation_with_cache(package, library_id, generation, expected_signer, None)
}

fn verified_generation_with_cache(
    package: &Path,
    library_id: &str,
    generation: &str,
    expected_signer: Option<&str>,
    cache: Option<&Path>,
) -> Result<Manifest, String> {
    if !is_valid_library_id(library_id) || !is_valid_generation_id(generation) {
        return Err("protected library generation identifier is invalid".into());
    }
    let manifest: Manifest = read_json(
        &package
            .join("generations")
            .join(format!("{generation}.json")),
    )
    .map_err(|error| format!("cannot read generation {generation}: {error}"))?;
    validate_manifest_ids(&manifest)?;
    if !matches!(manifest.schema, PACKAGE_SCHEMA | INDEX_SCHEMA)
        || manifest.library_id != library_id
        || manifest.generation != generation
    {
        return Err(format!("generation {generation} identity is invalid"));
    }
    verify_manifest_signature(&manifest, expected_signer)?;
    let mut paths = BTreeSet::new();
    // REQ-PAP-346: discover addresses from authenticated cached metadata,
    // but explicitly verify every protected node even if its cache is intact.
    let entries = if manifest.schema == INDEX_SCHEMA {
        if !manifest.entries.is_empty() {
            return Err("indexed generation has inconsistent entries".into());
        }
        let _ephemeral;
        let local = match cache {
            Some(cache) => index_cache(cache, &manifest.library_id)?,
            None => {
                _ephemeral = ephemeral_index_cache(None)?;
                _ephemeral.path().to_path_buf()
            }
        };
        let mut store = index_store::IndexStore::new(package, &local)?;
        let entries =
            path_index::PathIndex::new(&mut store).entries(manifest.index_root.as_deref())?;
        let mut nodes = BTreeMap::new();
        for (digest, path) in &store.visited {
            nodes.insert(
                digest.clone(),
                fs::metadata(path).map_err(|e| e.to_string())?.len(),
            );
        }
        verify_objects(&package.join("index"), &nodes)?;
        entries
            .into_iter()
            .filter(|entry| entry.role != "directory")
            .collect::<Vec<_>>()
    } else {
        manifest.entries.clone()
    };

    let mut objects = BTreeMap::new();
    for entry in &entries {
        validate_manifest_path(&entry.path)?;
        if !paths.insert(entry.path.to_lowercase()) {
            return Err(format!(
                "generation contains a duplicate path: {}",
                entry.path
            ));
        }
        if let Some(length) = objects.insert(entry.sha256.clone(), entry.length) {
            if length != entry.length {
                return Err("one protected digest declares conflicting lengths".into());
            }
        }
    }
    verify_objects(&package.join("objects"), &objects)?;
    Ok(manifest)
}

fn verify_objects(directory: &Path, objects: &BTreeMap<String, u64>) -> Result<(), String> {
    #[derive(Serialize)]
    struct Verification {
        source: PathBuf,
        sha256: String,
        length: u64,
    }
    let plan: Vec<_> = objects
        .iter()
        .map(|(digest, length)| Verification {
            source: directory.join(digest),
            sha256: digest.clone(),
            length: *length,
        })
        .collect();
    startup::report("verifying", Some(0), Some(plan.len()));
    // DET-PAP-341 (issue #1308): package verification reports its own count.
    progress::begin("verifying", plan.len());
    for (position, batch) in plan.chunks(128).enumerate() {
        if cloud_path(directory) {
            let input = transfer_temporary().map_err(|e| e.to_string())?;
            let receipt = transfer_temporary().map_err(|e| e.to_string())?;
            let result: Result<(), String> = (|| {
                write_json_atomic(&input, &batch).map_err(|e| e.to_string())?;
                coordinated_transfer("verify", &input, &receipt).map_err(|e| e.to_string())?;
                let observed: serde_json::Value = read_json(&receipt).map_err(|e| e.to_string())?;
                if observed != serde_json::json!({"completed":batch.len(),"total":batch.len()}) {
                    return Err(
                        "storage coordinator did not verify the complete object batch".into(),
                    );
                }
                Ok(())
            })();
            let _ = fs::remove_file(input);
            let _ = fs::remove_file(receipt);
            result?;
        } else {
            for entry in batch {
                let (digest, length) = digest_file(&entry.source).map_err(|e| e.to_string())?;
                if digest != entry.sha256 || length != entry.length {
                    return Err(format!(
                        "protected object {} failed verification",
                        entry.sha256
                    ));
                }
            }
        }
        progress::advance_by(batch.len() as u64);
        startup::report(
            "verifying",
            Some(position * 128 + batch.len()),
            Some(plan.len()),
        );
    }
    Ok(())
}

fn materialize(
    cache: &Path,
    support: &Path,
    package: &Path,
    manifest: &Manifest,
) -> Result<(usize, usize), String> {
    fs::create_dir_all(cache).map_err(|e| format!("cannot create working library cache: {e}"))?;
    owner_directory(cache).map_err(|e| e.to_string())?;
    let entries = manifest_entries_with_directories(package, manifest, Some(cache))?;
    let expected: BTreeMap<&str, &Entry> = entries
        .iter()
        .filter(|entry| !plugin_runtime_path(Path::new(&entry.path)))
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mut actual = Vec::new();
    collect_files(cache, cache, &mut actual)?;
    progress::flush_seen();
    let mut quarantine = Vec::new();
    let mut repaired = 0;
    // REQ-PAP-346 / DET-PAP-341 (issue #1308): comparing the working cache
    // with the manifest reports its own count before the comparison loop.
    progress::begin("checking", actual.len());
    for relative in actual {
        let text = normalized_relative(&relative)?;
        let current = cache.join(&relative);
        match expected.get(text.as_str()) {
            Some(entry) => {
                let matches = digest_file(&current)
                    .map(|(digest, length)| digest == entry.sha256 && length == entry.length)
                    .unwrap_or(false);
                if !matches {
                    quarantine.push(relative);
                }
            }
            None => quarantine.push(relative),
        }
        progress::advance_by(1);
    }
    let quarantine_root =
        support
            .join("Library Recovery")
            .join(format!("{}-{}", now_ms(), random_id()?));
    for relative in &quarantine {
        let source = cache.join(relative);
        let destination = quarantine_root.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::rename(&source, &destination)
            .map_err(|e| format!("cannot quarantine {}: {e}", relative.display()))?;
    }
    // REQ-PAP-293/294: an indexed generation authenticates empty application
    // directories too. Restore that structure before runtime construction so
    // a returning read-only device never mistakes mkdir-p for a new write.
    for entry in entries.iter().filter(|entry| entry.role == "directory") {
        let destination = cache.join(&entry.path);
        if !destination.is_dir() {
            indexed::restore_entry(cache, package, entry)?;
        }
    }
    let mut transfers = BTreeMap::<String, Vec<&Entry>>::new();
    for entry in entries
        .iter()
        .filter(|entry| entry.role != "directory" && !plugin_runtime_path(Path::new(&entry.path)))
    {
        let valid = digest_file(&cache.join(&entry.path))
            .is_ok_and(|(hash, length)| hash == entry.sha256 && length == entry.length);
        if !valid {
            transfers
                .entry(entry.sha256.clone())
                .or_default()
                .push(entry);
        }
    }
    progress::plan(transfers.len());
    for entries in transfers.into_values() {
        let first = entries[0];
        indexed::restore_entry(cache, package, first)?;
        repaired += 1;
        for entry in &entries[1..] {
            let destination = cache.join(&entry.path);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            copy_atomic(&cache.join(&first.path), &destination).map_err(|e| e.to_string())?;
            if digest_file(&destination).map_err(|e| e.to_string())?
                != (entry.sha256.clone(), entry.length)
            {
                return Err("local restored copy failed verification".into());
            }
            repaired += 1;
        }
        progress::completed();
    }
    if !quarantine.is_empty() {
        let report = serde_json::json!({
            "schema": 1,
            "library_id": manifest.library_id,
            "generation": manifest.generation,
            "quarantined": quarantine.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()
        });
        write_json_atomic(&quarantine_root.join("report.json"), &report)
            .map_err(|e| e.to_string())?;
    }
    Ok((repaired, quarantine.len()))
}

/// Authenticate an offline cache without changing it. A signed manifest is
/// useful only when the cache contains exactly the durable files it names;
/// otherwise Papyrus must refuse the cache until the protected package can be
/// reached and used for repair.
fn verify_cache_exact(cache: &Path, manifest: &Manifest) -> Result<(), String> {
    let entries = manifest_entries(Path::new("/unavailable-library"), manifest, Some(cache))?;
    let expected: BTreeMap<&str, &Entry> = entries
        .iter()
        .filter(|entry| !plugin_runtime_path(Path::new(&entry.path)))
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mut actual = Vec::new();
    collect_files(cache, cache, &mut actual)?;
    if actual.len() != expected.len() {
        return Err(
            "the protected location is unavailable and the local cache does not exactly match its last authenticated generation"
                .into(),
        );
    }
    for relative in actual {
        let text = normalized_relative(&relative)?;
        let entry = expected.get(text.as_str()).ok_or_else(|| {
            format!(
                "the protected location is unavailable and the local cache contains an unauthenticated entry: {text}"
            )
        })?;
        let (digest, length) = digest_file(&cache.join(&relative))
            .map_err(|error| format!("cannot authenticate offline cache entry {text}: {error}"))?;
        if digest != entry.sha256 || length != entry.length {
            return Err(format!(
                "the protected location is unavailable and local cache entry {text} does not match the last authenticated generation"
            ));
        }
    }
    Ok(())
}

fn collect_files(root: &Path, directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    collect_files_counting(root, directory, output, true)
}

/// The same walk without reporting found items (a space estimate is not a
/// preparation step the user waits for).
fn collect_files_quietly(
    root: &Path,
    directory: &Path,
    output: &mut Vec<PathBuf>,
) -> Result<(), String> {
    collect_files_counting(root, directory, output, false)
}

fn collect_files_counting(
    root: &Path,
    directory: &Path,
    output: &mut Vec<PathBuf>,
    count: bool,
) -> Result<(), String> {
    #[cfg(test)]
    count_work(|work| work.inventory += 1);
    if !directory.exists() {
        return Ok(());
    }
    for child in fs::read_dir(directory)
        .map_err(|e| format!("cannot inspect {}: {e}", directory.display()))?
    {
        let child = child.map_err(|e| e.to_string())?;
        let path = child.path();
        let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
        if excluded(relative) {
            continue;
        }
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "symbolic link is not valid durable library data: {}",
                relative.display()
            ));
        }
        if metadata.is_dir() {
            collect_files_counting(root, &path, output, count)?;
        } else if metadata.is_file() {
            output.push(relative.to_path_buf());
            if count {
                progress::seen(1);
            }
        } else {
            return Err(format!(
                "unsupported durable library entry: {}",
                relative.display()
            ));
        }
    }
    Ok(())
}

// REQ-PAP-290 / DET-PAP-286: the launcher owns only these runtime roots.
// Check descendants too: historical manifests may contain ordinary cache files.
fn plugin_runtime_path(relative: &Path) -> bool {
    let mut parts = relative.iter();
    parts.next() == Some(std::ffi::OsStr::new("plugin-data"))
        && parts.next().is_some()
        && parts.next() == Some(std::ffi::OsStr::new("servers"))
        && parts.next().is_some()
        && matches!(
            parts.next().and_then(|part| part.to_str()),
            Some("cache" | "tmp")
        )
}

/// Issue #1461 / DET-PAP-372: start a library copy the Vault restore fills.
pub(crate) fn vault_copy_directory(support: &Path) -> Result<(String, PathBuf), String> {
    copies::vault_directory(support)
}

/// Issue #1461 / DET-PAP-372: complete a filled Vault copy.
pub(crate) fn finish_vault_copy(
    support: &Path,
    id: String,
    directory: &Path,
) -> Result<copies::LibraryCopy, String> {
    copies::finish_vault(support, id, directory)
}

/// Issue #1461: the complete library copies, newest first.
#[cfg(test)]
pub(crate) fn copies_list(support: &Path) -> Vec<LibraryCopy> {
    copies::list(support)
}

/// Issue #1461: the copy root, so a failed restore can remove what it made.
#[cfg(test)]
pub(crate) fn library_copies_root(support: &Path) -> PathBuf {
    copies::root(support)
}

/// Issue #1461: the identity and document counts a Vault manifest records,
/// counted the same way as a library copy's.
pub(crate) fn count_library(cache: &Path) -> (usize, usize) {
    discovery::count_library(cache)
}

pub(crate) fn excluded(relative: &Path) -> bool {
    relative
        .ancestors()
        .filter(|path| !path.as_os_str().is_empty())
        .any(excluded_entry)
}

fn excluded_entry(relative: &Path) -> bool {
    if plugin_runtime_path(relative) {
        return true;
    }
    // REQ-PAP-290/301: search generations are disposable, never protected authority.
    let parts: Vec<_> = relative.iter().filter_map(|part| part.to_str()).collect();
    if matches!(
        parts.as_slice(),
        ["identities", "profiles" | "retired", _, "derived", ..]
    ) {
        return true;
    }
    let name = relative.file_name().and_then(|v| v.to_str()).unwrap_or("");
    if name.starts_with(".papyrus") || name.ends_with(".tmp") || name == ".runtime-session.json" {
        return true;
    }
    let normalized = parts.join("/");
    if crate::platform::vault_excluded_setting(&normalized) {
        return true;
    }
    matches!(relative.components().next(), Some(Component::Normal(value)) if matches!(value.to_str(), Some("cache" | "models" | "logs" | "tmp")))
}

fn role_for(relative: &Path) -> String {
    match relative.components().next().and_then(|c| match c {
        Component::Normal(v) => v.to_str(),
        _ => None,
    }) {
        Some("identities") => "identity",
        Some("plugins") => "plugin-durable",
        Some("published") => "publication",
        _ => "library",
    }
    .to_string()
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): where a library-relative path
/// sorts in the package index. Neighbours here share index pages, so a change
/// to a run of them rewrites few pages.
pub(crate) fn index_order(relative: &Path) -> Option<String> {
    normalized_relative(relative)
        .ok()
        .map(|path| path_index::path_key(&path))
}

fn normalized_relative(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let value = value.to_str().ok_or("durable paths must be UTF-8")?;
                if value.is_empty() || value == "." || value == ".." || value.contains(['/', '\0'])
                {
                    return Err("durable path contains an unsafe component".into());
                }
                parts.push(value);
            }
            _ => return Err("durable path must be relative and normalized".into()),
        }
    }
    if parts.is_empty() {
        return Err("durable path cannot be empty".into());
    }
    Ok(parts.join("/"))
}

fn validate_manifest_path(path: &str) -> Result<(), String> {
    let normalized = normalized_relative(Path::new(path))?;
    if normalized != path {
        return Err(format!("manifest path is not canonical: {path}"));
    }
    Ok(())
}

/// REQ-PAP-290: a development build that declares its own Application Support
/// directory uses `.Papyrus Library <that directory>.papyruslibrary` inside
/// the production container. The production name `Papyrus` does not gain a
/// second accepted package.
fn development_package_name() -> Option<String> {
    let name = std::env::var("PAPYRUS_SUPPORT_DIRECTORY").ok()?;
    if name.is_empty()
        || name == "Papyrus"
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0'])
    {
        return None;
    }
    Some(format!(".Papyrus Library {name}.papyruslibrary"))
}

fn accepted_package_basename(name: Option<&str>) -> bool {
    match name {
        Some(PACKAGE_NAME) | Some(LEGACY_PACKAGE_NAME) => true,
        Some(name) => development_package_name().as_deref() == Some(name),
        None => false,
    }
}

fn validate_absolute_package(path: &Path) -> Result<PathBuf, String> {
    let package_name = path.file_name().and_then(|value| value.to_str());
    if !path.is_absolute() || !accepted_package_basename(package_name) {
        return Err(
            "protected library package must use Papyrus's managed package name at an absolute path"
                .into(),
        );
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("protected library package path is not normalized".into());
    }
    Ok(path.to_path_buf())
}

fn library_signing_key(support: &Path) -> Result<SigningKey, String> {
    let path = support.join(SIGNING_KEY_FILE);
    let seed = if path.exists() {
        let bytes =
            fs::read(&path).map_err(|e| format!("cannot read library integrity key: {e}"))?;
        <[u8; 32]>::try_from(bytes.as_slice())
            .map_err(|_| "library integrity key has an invalid length")?
    } else {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("randomness unavailable: {e}"))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("cannot create library integrity key: {e}"))?;
        file.write_all(&seed).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        owner_file(&path).map_err(|e| e.to_string())?;
        seed
    };
    Ok(SigningKey::from_bytes(&seed))
}

fn signer_id(key: &VerifyingKey) -> String {
    URL_SAFE_NO_PAD.encode(key.as_bytes())
}

fn unsigned_manifest(manifest: &Manifest) -> Result<Vec<u8>, String> {
    let mut unsigned = manifest.clone();
    unsigned.signature.clear();
    serde_json::to_vec(&unsigned).map_err(|e| format!("cannot encode generation for signing: {e}"))
}

fn verify_manifest_signature(
    manifest: &Manifest,
    expected_signer: Option<&str>,
) -> Result<(), String> {
    if expected_signer.is_some_and(|expected| expected != manifest.signer_public_key) {
        return Err("generation signer does not match the trusted library integrity key".into());
    }
    let public = URL_SAFE_NO_PAD
        .decode(&manifest.signer_public_key)
        .map_err(|_| "generation signer is not valid base64")?;
    let public: [u8; 32] = public
        .try_into()
        .map_err(|_| "generation signer has an invalid length")?;
    let key = VerifyingKey::from_bytes(&public)
        .map_err(|_| "generation signer is not a valid Ed25519 key")?;
    let signature = URL_SAFE_NO_PAD
        .decode(&manifest.signature)
        .map_err(|_| "generation signature is not valid base64")?;
    let signature = Signature::from_slice(&signature)
        .map_err(|_| "generation signature has an invalid length")?;
    key.verify(&unsigned_manifest(manifest)?, &signature)
        .map_err(|_| "generation manifest signature failed verification".into())
}

fn digest_file(path: &Path) -> io::Result<(String, u64)> {
    #[cfg(test)]
    count_work(|work| work.hash_bytes += fs::metadata(path).map(|m| m.len()).unwrap_or(0));
    if cloud_path(path) {
        let temporary = transfer_temporary()?;
        let result =
            coordinated_transfer("read", path, &temporary).and_then(|_| digest_file(&temporary));
        let _ = fs::remove_file(temporary);
        return result;
    }
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut length = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
        length += read as u64;
    }
    Ok((hex(&digest.finalize()), length))
}

fn copy_atomic(source: &Path, destination: &Path) -> io::Result<()> {
    if cloud_path(source) {
        coordinated_transfer("read", source, destination)?;
        owner_file(destination)?;
        return destination.parent().map(sync_directory).unwrap_or(Ok(()));
    }
    if cloud_path(destination) {
        return coordinated_transfer("write", source, destination);
    }
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".papyrus-{}.tmp",
        random_id().map_err(io::Error::other)?
    ));
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    io::copy(&mut input, &mut output)?;
    flush_file(&output)?;
    drop(output);
    fs::rename(&temporary, destination)?;
    sync_directory(parent)
}

/// Give a file the present time as its modification time.
#[cfg(unix)]
fn touch(path: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte"))?;
    // SAFETY: `path` is a valid C string; a null `times` means now.
    if unsafe { libc::utimes(path.as_ptr(), std::ptr::null()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(not(unix))]
fn touch(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// A full device flush of one file (`F_FULLFSYNC` on macOS).
fn flush_file(file: &File) -> io::Result<()> {
    #[cfg(test)]
    count_work(|work| work.full_flushes += 1);
    file.sync_all()
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1754): copy an immutable file of a
/// batch to a local destination and hand it to the device without a device
/// cache flush and without flushing its folder. The caller flushes each
/// folder once after the batch, before anything selects the files; that full
/// flush makes the handed files durable too, as in `RecordIndex::publish`
/// (issue #1497).
fn copy_handed(source: &Path, destination: &Path) -> io::Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".papyrus-{}.tmp",
        random_id().map_err(io::Error::other)?
    ));
    let result = (|| {
        fs::copy(source, &temporary)?;
        // Issue #1733: a copy keeps its source's modification time. In the
        // package that time must say when the file was put there, because
        // the cleanup never removes a file younger than its grace period.
        touch(&temporary)?;
        crate::record_index::hand_to_device(&temporary)?;
        fs::rename(&temporary, destination)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    let bytes = if cloud_path(path) {
        let temporary = transfer_temporary()?;
        let result =
            coordinated_transfer("read", path, &temporary).and_then(|_| fs::read(&temporary));
        let _ = fs::remove_file(temporary);
        result?
    } else {
        fs::read(path)?
    };
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn write_json_atomic(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if cloud_path(path) {
        let temporary = transfer_temporary()?;
        let result = write_json_atomic(&temporary, value)
            .and_then(|_| coordinated_transfer("write", &temporary, path));
        let _ = fs::remove_file(temporary);
        return result;
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(
        ".papyrus-{}.tmp",
        random_id().map_err(io::Error::other)?
    ));
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(&bytes)?;
    flush_file(&file)?;
    drop(file);
    owner_file(&temporary)?;
    fs::rename(&temporary, path)?;
    sync_directory(parent)
}

fn ensure_storage_notice(package: &Path) -> Result<bool, String> {
    let parent = package
        .parent()
        .ok_or_else(|| "the library package has no parent folder".to_string())?;
    let notice = parent.join(NOTICE_NAME);
    if notice.exists() {
        let metadata = fs::symlink_metadata(&notice)
            .map_err(|error| format!("cannot inspect the Papyrus library notice: {error}"))?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(format!(
                "the chosen folder already contains an unrelated {NOTICE_NAME}"
            ));
        }
        let bytes = fs::read(&notice)
            .map_err(|error| format!("cannot read the Papyrus library notice: {error}"))?;
        if bytes != NOTICE_CONTENT.as_bytes() {
            return Err(format!(
                "the chosen folder already contains an unrelated {NOTICE_NAME}"
            ));
        }
        return Ok(false);
    }
    let temporary = parent.join(format!(".papyrus-notice-{}.tmp", random_id()?));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(NOTICE_CONTENT.as_bytes())?;
        file.sync_all()?;
        owner_file(&temporary)?;
        fs::rename(&temporary, &notice)?;
        sync_directory(parent)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!("cannot create the Papyrus library notice: {error}"));
    }
    Ok(true)
}

fn ensure_storage_notice_and_protect(package: &Path) -> Result<bool, String> {
    let notice_created = ensure_storage_notice(package)?;
    if let Err(error) = hide_package(package) {
        if notice_created {
            let _ = remove_storage_notice(package);
        }
        return Err(format!(
            "cannot protect the library package after writing its notice: {error}"
        ));
    }
    Ok(notice_created)
}

fn remove_storage_notice(package: &Path) -> Result<(), String> {
    let parent = package
        .parent()
        .ok_or_else(|| "the library package has no parent folder".to_string())?;
    let notice = parent.join(NOTICE_NAME);
    if !notice.exists() {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(&notice)
        .map_err(|error| format!("cannot inspect the Papyrus library notice: {error}"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Ok(());
    }
    let bytes = fs::read(&notice)
        .map_err(|error| format!("cannot read the Papyrus library notice: {error}"))?;
    if bytes != NOTICE_CONTENT.as_bytes() {
        return Ok(());
    }
    fs::remove_file(&notice)
        .map_err(|error| format!("cannot remove the former Papyrus library notice: {error}"))?;
    sync_directory(parent).map_err(|error| error.to_string())
}

fn another_managed_package_remains(package: &Path) -> bool {
    let Some(parent) = package.parent() else {
        return false;
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return false;
    };
    entries.flatten().any(|entry| {
        if package
            .file_name()
            .is_some_and(|name| entry.file_name() == name)
        {
            return false;
        }
        let Ok(name) = entry.file_name().into_string() else {
            return false;
        };
        if !accepted_package_basename(Some(&name)) {
            return false;
        }
        fs::symlink_metadata(entry.path())
            .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
    })
}

fn remove_managed_location(package: &Path) -> Result<(), String> {
    let package = if package.exists() {
        let package = validate_absolute_package(package)?;
        let metadata = fs::symlink_metadata(&package)
            .map_err(|error| format!("cannot inspect the former Papyrus library: {error}"))?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("the former Papyrus library is not a managed package directory".into());
        }
        fs::remove_dir_all(&package).map_err(|error| {
            format!("the library moved, but its former package could not be removed: {error}")
        })?;
        package
    } else {
        package.to_path_buf()
    };
    // The development package shares its parent notice with the shipping
    // library. Remove that notice only when this was the last managed package.
    if !another_managed_package_remains(&package) {
        remove_storage_notice(&package)?;
    }
    if let Some(parent) = package.parent() {
        sync_directory(parent).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Issue #1334: take back an authority a failed move recorded, so the next
/// start opens the local library the app kept running on.
fn roll_back_authority(authority_path: &Path) -> Result<(), String> {
    match fs::remove_file(authority_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "the move failed and its library record could not be taken back: {error}"
            ))
        }
    }
    match authority_path.parent() {
        Some(parent) => sync_directory(parent).map_err(|error| error.to_string()),
        None => Ok(()),
    }
}

#[cfg(test)]
thread_local! {
    /// UT-PAP-824: fail a move right after it recorded the authority.
    static FAIL_AFTER_AUTHORITY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn fail_after_authority_write() -> Result<(), String> {
    if FAIL_AFTER_AUTHORITY.with(|fail| fail.replace(false)) {
        return Err("test: the move failed after recording its authority".into());
    }
    Ok(())
}

fn remove_obsolete_recoveries(support: &Path, library_id: &str) -> Result<(), String> {
    let root = support.join("Library Recovery");
    if !root.exists() {
        return Ok(());
    }
    let stable = format!("Verified-{library_id}.papyruslibrary");
    let prefix = format!("Verified-{library_id}-");
    for entry in fs::read_dir(&root)
        .map_err(|error| format!("cannot inspect obsolete library recovery: {error}"))?
    {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != stable && !(name.starts_with(&prefix) && name.ends_with(".papyruslibrary")) {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("obsolete library recovery is not a managed package directory".into());
        }
        fs::remove_dir_all(entry.path())
            .map_err(|error| format!("cannot remove obsolete library recovery: {error}"))?;
    }
    sync_directory(&root).map_err(|error| error.to_string())
}

fn remove_authority_for_local(support: &Path, authority: &Authority) -> Result<(), String> {
    let authority_path = support.join(AUTHORITY_FILE);
    fs::remove_file(&authority_path)
        .map_err(|error| format!("cannot clear protected library authority: {error}"))?;
    if let Err(error) = sync_authority_directory(support) {
        write_json_atomic(&authority_path, authority).map_err(|restore_error| {
            format!(
                "cannot make local library selection durable ({error}); protected authority restoration also failed: {restore_error}"
            )
        })?;
        return Err(format!(
            "cannot make local library selection durable: {error}; protected authority was restored"
        ));
    }
    Ok(())
}

#[cfg(test)]
fn sync_authority_directory(path: &Path) -> io::Result<()> {
    if std::env::var_os("PAPYRUS_TEST_AUTHORITY_REMOVE_FAIL").is_some() {
        return Err(io::Error::other("fixture refused authority removal sync"));
    }
    sync_directory(path)
}

#[cfg(not(test))]
fn sync_authority_directory(path: &Path) -> io::Result<()> {
    sync_directory(path)
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    count_work(|work| work.full_flushes += 1);
    crate::library_fs::sync_path_unwrapped(path)
}

fn resolve_storage_coordinator_with(
    allow_test_overrides: bool,
    env_path: Option<&std::ffi::OsStr>,
    current_exe: Option<&Path>,
) -> Option<PathBuf> {
    let helper = env_path.map(PathBuf::from)?;
    if !helper.is_absolute() || !helper.is_file() {
        return None;
    }
    if allow_test_overrides {
        return Some(helper);
    }
    let sibling = current_exe?.with_file_name(if cfg!(windows) {
        "PapyrusStorageCoordinator.exe"
    } else {
        "PapyrusStorageCoordinator"
    });
    let helper_real = fs::canonicalize(&helper).ok()?;
    let sibling_real = fs::canonicalize(&sibling).ok()?;
    (helper_real == sibling_real).then_some(helper)
}

pub(super) fn verified_storage_coordinator() -> Option<PathBuf> {
    let current_exe = std::env::current_exe().ok();
    resolve_storage_coordinator_with(
        crate::secrets::test_overrides_permitted(),
        std::env::var_os("PAPYRUS_STORAGE_COORDINATOR").as_deref(),
        current_exe.as_deref(),
    )
}

fn cloud_path(path: &Path) -> bool {
    verified_storage_coordinator().is_some()
        && path.ancestors().any(|ancestor| {
            accepted_package_basename(ancestor.file_name().and_then(|value| value.to_str()))
        })
}

fn transfer_temporary() -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "papyrus-storage-transfer-{}",
        random_id().map_err(io::Error::other)?
    ));
    if path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "storage transfer path collision",
        ));
    }
    Ok(path)
}

fn is_retryable_coordinator_failure(operation: &str, exit_code: Option<i32>, stderr: &str) -> bool {
    // Only idempotent read/verify/status/batch operations may be retried.
    // Never retry non-idempotent writes, creates, or prunes.
    if !matches!(operation, "read" | "batch" | "verify" | "status") {
        return false;
    }
    // Exit 2 (usage), exit 3 (destinationExists), and None (signal/timeout) are permanent.
    if matches!(exit_code, None | Some(2) | Some(3)) {
        return false;
    }
    let lower = stderr.to_ascii_lowercase();
    const PERMANENT: &[&str] = &[
        "integrity",
        "digest",
        "hash",
        "length",
        "no such file",
        "doesn't exist",
        "does not exist",
        "not found",
        "not a regular file",
        "invalid",
        "corrupt",
        "refused",
        "usage:",
        "destination exists",
        "already exists",
    ];
    !PERMANENT.iter().any(|needle| lower.contains(needle))
}

fn coordinator_retry_delays() -> &'static [Duration] {
    #[cfg(test)]
    {
        static DELAYS: [Duration; 2] = [Duration::from_millis(5), Duration::from_millis(5)];
        &DELAYS
    }
    #[cfg(not(test))]
    {
        static DELAYS: [Duration; 2] = [Duration::from_millis(150), Duration::from_millis(400)];
        &DELAYS
    }
}

fn coordinated_transfer(operation: &str, source: &Path, destination: &Path) -> io::Result<()> {
    let helper = verified_storage_coordinator()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "storage coordinator missing"))?;
    let delays = coordinator_retry_delays();
    for attempt in 0..=delays.len() {
        match coordinated_transfer_until_detail(
            &helper,
            operation,
            source,
            destination,
            COORDINATOR_STALL,
        ) {
            Ok(()) => return Ok(()),
            Err((error, exit_code, stderr)) => {
                if attempt < delays.len()
                    && error.kind() != io::ErrorKind::TimedOut
                    && is_retryable_coordinator_failure(operation, exit_code, &stderr)
                {
                    std::thread::sleep(delays[attempt]);
                    continue;
                }
                return Err(error);
            }
        }
    }
    unreachable!("retry loop always returns on final attempt")
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1316): how long a helper may go without a
/// progress mark. Its total time is unbounded while it keeps making progress.
const COORDINATOR_STALL: Duration = Duration::from_secs(30);

// DET-PAP-341: a File Provider stall must not leave an immortal publisher.
// Private diagnostic and progress files avoid both a full pipe and a pipe
// inherited by a helper descendant extending the deadline after the parent
// exits. The helper appends one mark to its progress file per completed object
// and while iCloud downloads a requested item; growth restarts the stall clock.
#[cfg(test)]
fn coordinated_transfer_until(
    helper: &Path,
    operation: &str,
    source: &Path,
    destination: &Path,
    stall: Duration,
) -> io::Result<()> {
    coordinated_transfer_until_detail(helper, operation, source, destination, stall)
        .map_err(|(error, _, _)| error)
}

fn coordinated_transfer_until_detail(
    helper: &Path,
    operation: &str,
    source: &Path,
    destination: &Path,
    stall: Duration,
) -> Result<(), (io::Error, Option<i32>, String)> {
    let diagnostic_path = transfer_temporary().map_err(|e| (e, None, String::new()))?;
    let progress_path = transfer_temporary().map_err(|e| (e, None, String::new()))?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut diagnostic = options
        .open(&diagnostic_path)
        .map_err(|e| (e, None, String::new()))?;
    #[cfg(windows)]
    crate::private_fs::owner_only_file(&diagnostic_path).map_err(|e| (e, None, String::new()))?;
    let progress = match options.open(&progress_path) {
        Ok(progress) => progress,
        Err(error) => {
            drop(diagnostic);
            let _ = fs::remove_file(&diagnostic_path);
            return Err((error, None, String::new()));
        }
    };
    let result = (|| -> Result<(), (io::Error, Option<i32>, String)> {
        let mut command = Command::new(helper);
        command
            .arg(operation)
            .arg(source)
            .arg(destination)
            .stdin(Stdio::null())
            .stdout(progress.try_clone().map_err(|e| (e, None, String::new()))?)
            .stderr(
                diagnostic
                    .try_clone()
                    .map_err(|e| (e, None, String::new()))?,
            );
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|e| (e, None, String::new()))?;
        let mut last_progress = Instant::now();
        let mut marks = 0;
        let status = loop {
            let observed = progress.metadata().map(|meta| meta.len()).unwrap_or(marks);
            if observed > marks {
                marks = observed;
                last_progress = Instant::now();
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if last_progress.elapsed() < stall => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                outcome => {
                    // The child is still unreaped, so its process-group ID
                    // cannot have been recycled for an unrelated process.
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-(child.id() as i32), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err((
                        match outcome {
                            Err(error) => error,
                            _ => io::Error::new(
                                io::ErrorKind::TimedOut,
                                format!("Storage coordination timed out during {operation}; check the library location and retry."),
                            ),
                        },
                        None,
                        String::new(),
                    ));
                }
            }
        };
        if !status.success() {
            diagnostic.rewind().map_err(|e| (e, None, String::new()))?;
            let mut bytes = Vec::new();
            (&mut diagnostic)
                .take(16 * 1024)
                .read_to_end(&mut bytes)
                .map_err(|e| (e, None, String::new()))?;
            let message = String::from_utf8_lossy(&bytes).trim().to_string();
            let err = io::Error::other(if message.is_empty() {
                format!("Storage coordination failed during {operation}: {status}")
            } else {
                message.clone()
            });
            return Err((err, status.code(), message));
        }
        Ok(())
    })();
    drop(diagnostic);
    drop(progress);
    let _ = fs::remove_file(diagnostic_path);
    let _ = fs::remove_file(progress_path);
    result
}

fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| format!("randomness unavailable: {error}"))?;
    Ok(hex(&bytes))
}

fn device_identity(support: &Path) -> Result<(String, String), String> {
    let path = support.join(".papyrus-device-id");
    let id = if path.exists() {
        let value =
            fs::read_to_string(&path).map_err(|e| format!("cannot read device identity: {e}"))?;
        let value = value.trim();
        if value.len() != 32 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("stored device identity is invalid".into());
        }
        value.to_string()
    } else {
        let value = random_id()?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| e.to_string())?;
        file.write_all(value.as_bytes())
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        owner_file(&path).map_err(|e| e.to_string())?;
        value
    };
    let name = std::env::var("PAPYRUS_DEVICE_NAME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "This Mac".to_string());
    Ok((id, name))
}

fn lease_expiry() -> u128 {
    #[cfg(test)]
    {
        let duration = TEST_LEASE_DURATION_MS.load(std::sync::atomic::Ordering::SeqCst);
        if duration > 0 {
            return now_ms().saturating_add(duration as u128);
        }
    }
    if let Some(duration) = development_lease_duration_ms() {
        return now_ms().saturating_add(duration);
    }
    now_ms().saturating_add(5 * 60 * 1000)
}

/// Issue #1309 browser specs: a short writer lease so `expired` is reachable.
/// Honoured only in test and development builds, like the other storage seams.
#[cfg(any(test, debug_assertions, feature = "development-build"))]
fn development_lease_duration_ms() -> Option<u128> {
    std::env::var("PAPYRUS_TEST_LEASE_DURATION_MS")
        .ok()
        .and_then(|value| value.parse::<u128>().ok())
        .filter(|value| (1..=5 * 60 * 1000).contains(value))
}

#[cfg(not(any(test, debug_assertions, feature = "development-build")))]
fn development_lease_duration_ms() -> Option<u128> {
    None
}

/// Issue #1308 browser specs: a bounded per-item delay in the inventory walk so
/// preparation progress is observable. Test and development builds only.
#[cfg(any(test, debug_assertions, feature = "development-build"))]
fn development_walk_delay() {
    if let Some(delay) = std::env::var("PAPYRUS_TEST_STORAGE_WALK_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1..=100).contains(value))
    {
        std::thread::sleep(Duration::from_millis(delay));
    }
}

#[cfg(not(any(test, debug_assertions, feature = "development-build")))]
fn development_walk_delay() {}

fn hex(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push(TABLE[(byte >> 4) as usize] as char);
        value.push(TABLE[(byte & 15) as usize] as char);
    }
    value
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[cfg(unix)]
fn owner_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}
#[cfg(not(unix))]
fn owner_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn owner_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}
#[cfg(not(unix))]
fn owner_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn protect_immutable_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o400))
}
#[cfg(not(unix))]
fn protect_immutable_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// DET-PAP-288: keep the stable managed package out of ordinary Finder
/// browsing and make every completed immutable payload owner-read-only. HEAD
/// and the owner-only directories remain replaceable so later publication and
/// synchronization can continue without weakening the immutable files.
fn protect_package(package: &Path) -> io::Result<()> {
    for directory in [
        package.join("objects"),
        package.join("generations"),
        package.join("index"),
    ] {
        if !directory.exists() {
            continue;
        }
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "immutable library entry is not a regular file: {}",
                        path.display()
                    ),
                ));
            }
            protect_immutable_file(&path)?;
        }
    }
    protect_package_shell(package)
}

fn protect_package_shell(package: &Path) -> io::Result<()> {
    for directory in [
        package.to_path_buf(),
        package.join("objects"),
        package.join("generations"),
    ] {
        owner_directory(&directory)?;
    }
    protect_immutable_file(&package.join("library.json"))?;
    let head = package.join("HEAD");
    if head.exists() {
        owner_file(&head)?;
    }
    hide_package(package)
}

#[cfg(target_os = "macos")]
fn hide_package(package: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(package.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "library package path contains a null byte",
        )
    })?;
    let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::lstat(path.as_ptr(), &mut metadata) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if metadata.st_flags & libc::UF_HIDDEN == 0
        && unsafe { libc::chflags(path.as_ptr(), metadata.st_flags | libc::UF_HIDDEN) } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut verified: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::lstat(path.as_ptr(), &mut verified) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if verified.st_flags & libc::UF_HIDDEN == 0 {
        return Err(io::Error::other(
            "library package hidden flag was not retained",
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn hide_package(_package: &Path) -> io::Result<()> {
    Ok(())
}

// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tempfile::TempDir;

    pub(super) static ENVIRONMENT: Mutex<()> = Mutex::new(());
    /// Issue #1605: `ENVIRONMENT` holds no data, so a panic in one test must
    /// not poison it and hide the first failure behind every later test.
    pub(super) fn environment() -> std::sync::MutexGuard<'static, ()> {
        ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: a supposed outside mutation has our own PID and is
    // correctly suppressed by the production native IgnoreSelf stream.
    pub(super) fn external_changes(writes: &[(&Path, &[u8])], removals: &[&Path]) {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-524 / UT-PAP-525 / UT-PAP-526 / IT-PAP-202
        // COUNTEREXAMPLE: recovery starts before the OS event service has
        // reported an otherwise durable foreign write or deletion.
        #[cfg(target_os = "macos")]
        let native = crate::library_fs::NativeExternalFixture::observe(
            &writes
                .iter()
                .map(|(path, _)| *path)
                .chain(removals.iter().copied())
                .collect::<Vec<_>>(),
        )
        .unwrap();
        #[cfg(target_os = "macos")]
        let actor_writes = writes
            .iter()
            .copied()
            .chain([(native.marker(), b"native fixture ready".as_slice())])
            .collect::<Vec<_>>();
        #[cfg(target_os = "macos")]
        external_actor(&actor_writes, removals);
        #[cfg(not(target_os = "macos"))]
        external_actor(writes, removals);
        #[cfg(target_os = "macos")]
        {
            let marker = native.marker().to_path_buf();
            assert_eq!(fs::read(&marker).unwrap(), b"native fixture ready");
            native.settle().unwrap();
            assert!(!marker.try_exists().unwrap());
        }
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628 / IT-PAP-202
    // COUNTEREXAMPLE: a second test process launcher escapes the closed spawn
    // inventory, or a supposed outside mutation is produced by this process.
    fn external_actor(writes: &[(&Path, &[u8])], removals: &[&Path]) {
        use std::io::Write;
        let mut writer = std::process::Command::new("python3")
            .arg("-c")
            .arg(
                r#"import json,os,pathlib,sys
ops=json.load(sys.stdin)
parents=set()
for name,data in ops['writes']:
    path=pathlib.Path(name)
    with path.open('wb') as file:
        file.write(bytes(data))
        file.flush()
        os.fsync(file.fileno())
    parents.add(path.parent)
for name in ops['removals']:
    path=pathlib.Path(name)
    path.unlink()
    parents.add(path.parent)
for parent in parents:
    fd=os.open(parent,os.O_RDONLY)
    try: os.fsync(fd)
    finally: os.close(fd)
"#,
            )
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        assert_ne!(writer.id(), std::process::id());
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(
                &serde_json::to_vec(&serde_json::json!({"writes":writes,"removals":removals}))
                    .unwrap(),
            )
            .unwrap();
        assert!(writer.wait().unwrap().success());
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: the outside actor reports completion without the
        // exact durable input which the following native repair must reject.
        for (path, bytes) in writes {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
        for path in removals {
            assert!(!path.try_exists().unwrap());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_628_native_fixture_requires_each_foreign_path() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a delivered readiness marker alone admits a fixture
        // whose requested outside source change was never reported by macOS.
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("unchanged.html");
        fs::write(&source, b"unchanged source").unwrap();
        let native = crate::library_fs::NativeExternalFixture::observe(&[&source]).unwrap();
        let marker = native.marker().to_path_buf();
        external_actor(&[(&marker, b"marker only")], &[]);
        let error = native.settle().unwrap_err();
        assert!(error.to_string().contains("unchanged.html"));
        assert_eq!(fs::read(&source).unwrap(), b"unchanged source");
        assert!(!marker.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_628_native_fixture_settles_historical_replay() {
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-628
        // COUNTEREXAMPLE: NativeExternalFixture::settle returns after live
        // delivery before macOS fseventsd persists the foreign write to its
        // historical store, so an immediate single historical replay from a
        // saved cursor misses the outside modification.
        let root = tempfile::tempdir().unwrap();
        let doc = root.path().join("document.html");
        fs::write(&doc, b"<p>initial</p>").unwrap();
        let cursor = crate::library_fs::current_event_cursor(root.path()).unwrap();
        external_changes(&[(&doc, b"<p>outside-change</p>")], &[]);
        let replayed = crate::library_fs::replay_paths_since(root.path(), cursor).unwrap();
        let canonical = fs::canonicalize(root.path()).unwrap().join("document.html");
        assert!(
            replayed.contains(&canonical),
            "immediate historical replay after external_changes missed {canonical:?}: {replayed:?}"
        );
    }

    /// Issue #1309 / DET-PAP-364: a second device whose library is empty finds
    /// the package at startup and joins it (formerly the silent adopt branch).
    pub(super) fn join_at_startup(
        cache: &Path,
        support: &Path,
        package: &Path,
    ) -> ProtectedLibrary {
        match ProtectedLibrary::discover_at_startup(cache, support, package) {
            (Some(library), None) => library,
            (library, discovered) => panic!(
                "expected a startup join, got library={} discovered={discovered:?}",
                library.is_some()
            ),
        }
    }

    #[cfg(unix)]
    fn make_owner_writable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    #[cfg(not(unix))]
    fn make_owner_writable(_path: &Path) {}

    fn fixture() -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let support = root.path().join("support");
        let cache = support.join("data");
        let package = root
            .path()
            .join("iCloud")
            .join(".Papyrus Library.papyruslibrary");
        fs::create_dir_all(cache.join("identities/me/documents/d1")).unwrap();
        fs::write(
            cache.join("identities/me/documents/d1/document.html"),
            b"<p>kept</p>",
        )
        .unwrap();
        (root, support, cache, package)
    }

    // Produce the exact signed legacy wire format, without exercising conversion.
    fn legacy_fixture(support: &Path, cache: &Path, package: &Path) -> (Authority, Manifest) {
        drop(
            ProtectedLibrary::prepare_declared(cache, support, Some(package.into()), "icloud")
                .unwrap(),
        );
        let mut authority: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
        let mut manifest = authority.cached_manifest.clone().unwrap();
        manifest.entries = manifest_entries(package, &manifest, Some(cache)).unwrap();
        manifest.schema = PACKAGE_SCHEMA;
        manifest.index_root = None;
        manifest.signature = URL_SAFE_NO_PAD.encode(
            library_signing_key(support)
                .unwrap()
                .sign(&unsigned_manifest(&manifest).unwrap())
                .to_bytes(),
        );
        write_json_atomic(
            &package
                .join("generations")
                .join(format!("{}.json", manifest.generation)),
            &manifest,
        )
        .unwrap();
        publish_head(
            package,
            &Head {
                schema: PACKAGE_SCHEMA,
                library_id: manifest.library_id.clone(),
                generation: manifest.generation.clone(),
                lease: manifest.lease.clone(),
            },
        )
        .unwrap();
        authority.cached_manifest = Some(manifest.clone());
        write_json_atomic(&support.join(AUTHORITY_FILE), &authority).unwrap();
        (authority, manifest)
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-1076
    // COUNTEREXAMPLE: the swept pages stay listed in the published
    // generation, verification restores or quarantines them, or a start with
    // nothing to remove still publishes a generation.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn ut_pap_1076_swept_folder_pages_leave_the_published_library() {
        use std::collections::BTreeSet;
        let _environment = environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join("protected").join(PACKAGE_NAME);
        let profile = cache.join("identities/profiles").join("a".repeat(64));
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::create_dir_all(package.parent().unwrap()).unwrap();
        std::fs::write(cache.join("content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let handle = ProtectedLibraryHandle::new(&cache, &support, Some(library));
        let library = handle.active().unwrap().unwrap();
        // Folder edits, each published like a request: replaced pages pile up.
        let folders = crate::library_folders::FolderIndex::new(&profile).unwrap();
        let mut names = BTreeSet::new();
        for n in 0..6 {
            let parent = folders.create(None, &format!("Projects {n:02}")).unwrap();
            let child = folders
                .create(Some(&parent.id), &format!("Drafts and notes {n:02}"))
                .unwrap();
            folders
                .rename(&child.id, &format!("Final reports {n:02}"))
                .unwrap();
            names.extend([parent.name, format!("Final reports {n:02}")]);
            library.commit().unwrap();
        }
        let records = profile
            .join(crate::library_folders::FILE_NAME)
            .with_extension("records");
        let on_disk = |records: &Path| -> BTreeSet<String> {
            std::fs::read_dir(records)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        };
        let published = |library: &ProtectedLibrary| -> BTreeSet<String> {
            let manifest = library
                .lock_state()
                .unwrap()
                .authority
                .cached_manifest
                .clone()
                .unwrap();
            manifest_entries(&package, &manifest, Some(&cache))
                .unwrap()
                .into_iter()
                .filter_map(|entry| {
                    let (directory, name) = entry.path.rsplit_once('/')?;
                    directory
                        .ends_with("library-folders.records")
                        .then(|| name.to_string())
                })
                .collect()
        };
        let before = on_disk(&records);
        assert_eq!(
            published(&library),
            before,
            "the generation lists every page file"
        );
        let generations = || {
            std::fs::read_dir(package.join("generations"))
                .unwrap()
                .count()
        };
        let (generation, saved) = (handle.status().generation, generations());
        // The first step removes its limit and publishes one generation.
        let step = before.len() / 4;
        let sweep = || Ok(crate::identities::sweep_replaced_folder_pages(&cache, step) > 0);
        assert_eq!(
            handle.startup_mutation(sweep).await.unwrap(),
            StartupMutation::Done
        );
        let first_step: BTreeSet<String> = before.difference(&on_disk(&records)).cloned().collect();
        assert_eq!(first_step.len(), step);
        assert_eq!(generations(), saved + 1, "one step, one generation");
        assert_eq!(published(&library), on_disk(&records));
        // The stepped sweep finishes the rest, one generation per step.
        let removed =
            crate::identities::sweep_replaced_folder_pages_in_steps(Some(&handle), &cache, step)
                .await
                .unwrap();
        let after = on_disk(&records);
        assert_eq!(after.len(), before.len() - step - removed);
        assert!(
            after.len() * 2 < before.len(),
            "most pages were replaced: {} of {} stay",
            after.len(),
            before.len()
        );
        assert_eq!(
            generations(),
            saved + 1 + removed.div_ceil(step),
            "one generation per step"
        );
        // A step takes the replaced pages that lie together in the package
        // index, so its save rewrites few index pages.
        let place = |name: &String| {
            index_order(
                &Path::new("identities/profiles")
                    .join("a".repeat(64))
                    .join("library-folders.records")
                    .join(name),
            )
            .unwrap()
        };
        let mut replaced: Vec<&String> = before.difference(&after).collect();
        replaced.sort_by_key(|name| place(name));
        let expected: BTreeSet<String> = replaced[..step]
            .iter()
            .map(|name| (*name).clone())
            .collect();
        assert_eq!(
            first_step, expected,
            "the first step is one run of the package index"
        );
        assert_ne!(handle.status().generation, generation);
        assert_eq!(
            published(&library),
            after,
            "the generation lists only reached pages"
        );
        assert!(library.journal.snapshot().unwrap().is_empty());
        // The index reads completely, also after a reopen, and verifies.
        let reopened = crate::library_folders::FolderIndex::new(&profile).unwrap();
        let listed: BTreeSet<String> = reopened
            .folders()
            .unwrap()
            .into_iter()
            .map(|folder| folder.name)
            .collect();
        assert_eq!(listed, names);
        assert_eq!(folders.folders().unwrap().len(), 12);
        let status = library.verify_and_repair().unwrap();
        assert_eq!(
            (status.repaired_entries, status.quarantined_entries),
            (0, 0)
        );
        assert_eq!(on_disk(&records), after, "verification restored nothing");
        // Nothing left to remove: no generation is published.
        let generation = handle.status().generation;
        assert_eq!(
            crate::identities::sweep_replaced_folder_pages_in_steps(Some(&handle), &cache, step)
                .await,
            Ok(0)
        );
        assert_eq!(handle.status().generation, generation);
        // A later edit and save work on the swept index.
        folders.create(None, "After the sweep").unwrap();
        library.commit().unwrap();
        assert!(published(&library).len() >= after.len());
    }

    // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
    // COUNTEREXAMPLE: a handler writes then returns an error, and the next
    // successful response publishes those failed-request bytes.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn it_pap_258_failed_http_mutation_cannot_leak_into_next_save() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
            Router,
        };
        use std::sync::Arc;
        use tower::ServiceExt;
        let _environment = environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let destination = root.path().join("protected");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(cache.join("content"), b"selected").unwrap();
        let library = ProtectedLibrary::prepare_declared(
            &cache,
            &support,
            Some(destination.join(PACKAGE_NAME)),
            "custom",
        )
        .unwrap()
        .unwrap();
        let handle = Arc::new(ProtectedLibraryHandle::new(&cache, &support, Some(library)));
        let before = handle.status().generation;
        let entered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let router = Router::new()
            .route(
                "/api/partial",
                axum::routing::post({
                    let cache = cache.clone();
                    move || {
                        let cache = cache.clone();
                        async move {
                            crate::library_fs::write(cache.join("content"), b"partial error")
                                .unwrap();
                            StatusCode::BAD_REQUEST
                        }
                    }
                }),
            )
            .route(
                "/api/next",
                axum::routing::post({
                    let entered = entered.clone();
                    move || {
                        let entered = entered.clone();
                        async move {
                            entered.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            StatusCode::NO_CONTENT
                        }
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Some(handle.clone()),
                crate::api::publish_mutation,
            ));
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/partial")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(handle.status().read_only);
        assert_eq!(handle.status().generation, before);
        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/next")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(entered.load(std::sync::atomic::Ordering::Relaxed), 0);
        handle.verify().await.unwrap();
        assert!(!handle.status().read_only);
        assert_eq!(handle.status().generation, before);
        assert_eq!(
            crate::library_fs::read(cache.join("content")).unwrap(),
            b"selected"
        );
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-1090
    // COUNTEREXAMPLE: Verify refuses its own restore as an external change, or
    // it accepts real outside bytes that arrive during the audit.
    #[test]
    fn ut_pap_1090_verify_after_failed_request_ignores_its_own_restore() {
        let _environment = environment();
        let failed_request = |outside: Option<&[u8]>| {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            let destination = root.path().join("protected");
            std::fs::create_dir_all(&cache).unwrap();
            std::fs::create_dir_all(&destination).unwrap();
            std::fs::write(cache.join("content"), b"selected").unwrap();
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(destination.join(PACKAGE_NAME)),
                "custom",
            )
            .unwrap()
            .unwrap();
            let before = library.status().generation;
            // A failed request: its bytes are written and enrolled, then refused.
            let checkpoint = library.mutation_checkpoint().unwrap();
            crate::library_fs::write(cache.join("content"), b"partial error").unwrap();
            library.refuse_failed_mutation(checkpoint).unwrap();
            assert!(library.status().read_only);
            // FSEvents delivers an event for the restored path in the audit
            // barrier, as it sometimes does despite IgnoreSelf.
            // FSEvents reports canonical paths (/private/var/…), as the journal root is.
            crate::library_fs::inject_audit_event(
                &std::fs::canonicalize(cache.join("content")).unwrap(),
                outside,
            );
            let result = library.verify_and_repair();
            (root, cache, library, before, result)
        };
        let (_root, cache, library, before, result) = failed_request(None);
        assert!(result.is_ok(), "Verify refused its own restore: {result:?}");
        assert!(!library.status().read_only);
        assert_eq!(library.status().generation, before);
        assert_eq!(
            crate::library_fs::read(cache.join("content")).unwrap(),
            b"selected"
        );
        // Real outside bytes that arrive during the audit are still refused,
        // and the library stays read-only until Verify runs again.
        let (_root, _cache, library, _before, result) = failed_request(Some(b"outside change"));
        assert!(
            result.is_err(),
            "Verify accepted an outside change: {result:?}"
        );
        assert!(library.status().read_only);
    }

    // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
    // COUNTEREXAMPLE: duplicate Retry queues a second audit, request cancellation
    // releases a live worker's guard, polling touches storage, or failure stays busy.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn it_pap_258_verification_admission_and_detached_completion() {
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let handle =
            std::sync::Arc::new(ProtectedLibraryHandle::new(&cache, &support, Some(library)));
        let gate = handle.lock_mutation().await;
        let task = tokio::spawn({
            let handle = handle.clone();
            async move { handle.verify().await }
        });
        for _ in 0..100 {
            if handle.status().verification_progress.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let waiting = handle.status().verification_progress.unwrap();
        assert!(!waiting.operation_id.is_empty());
        assert_eq!(waiting.phase, "waiting");
        assert_eq!(waiting.outcome, "running");
        assert_eq!(waiting.error, None);
        WORK.with(|w| w.set(WorkCount::default()));
        for _ in 0..100 {
            assert_eq!(
                handle.status().verification_progress.as_ref(),
                Some(&waiting)
            );
        }
        let work = WORK.with(|w| w.get());
        assert_eq!(work.inventory, 0);
        assert_eq!(work.hash_bytes, 0);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), handle.verify())
                .await
                .unwrap()
                .unwrap_err()
                .contains("already running")
        );
        task.abort();
        drop(gate);
        for _ in 0..400 {
            if handle
                .status()
                .verification_progress
                .as_ref()
                .is_some_and(|p| p.outcome != "running")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let complete = handle.status().verification_progress.unwrap();
        assert_eq!(
            complete,
            progress::VerificationProgress {
                phase: "complete".into(),
                outcome: "succeeded".into(),
                ..waiting
            }
        );
        let hidden = package.with_extension("unavailable");
        fs::rename(&package, &hidden).unwrap();
        assert!(handle.verify().await.is_err());
        let failed = handle.status().verification_progress.unwrap();
        assert_ne!(failed.operation_id, complete.operation_id);
        assert_eq!(failed.phase, "failed");
        assert_eq!(failed.outcome, "failed");
        assert!(failed.error.as_ref().is_some_and(|e| !e.is_empty()));
        assert!(handle.status().read_only);
        fs::rename(hidden, package).unwrap();
        let recovered = handle.verify().await.unwrap();
        assert!(!recovered.read_only);
        assert_eq!(
            recovered.verification_progress.unwrap().outcome,
            "succeeded"
        );
    }

    #[test]
    fn ut_pap_628_startup_converts_legacy_without_a_save_and_resumes_selection() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: conversion waits for a save, rewrites payloads, loses
        // legacy recovery, repeats an inventory, or cannot resume HEAD selection.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        external_changes(
            &[(
                &cache.join("identities/me/documents/d1/document.html"),
                b"<p>kept</p>",
            )],
            &[],
        );
        let (old_authority, legacy) = legacy_fixture(&support, &cache, &package);
        let old_bytes = fs::read(
            package
                .join("generations")
                .join(format!("{}.json", legacy.generation)),
        )
        .unwrap();
        let objects: Vec<_> = legacy
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.sha256.clone(),
                    fs::read(package.join("objects").join(&entry.sha256)).unwrap(),
                )
            })
            .collect();
        let converted =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap()
                .unwrap();
        let selected = converted
            .lock_state()
            .unwrap()
            .authority
            .cached_manifest
            .clone()
            .unwrap();
        assert_eq!(
            selected.schema, INDEX_SCHEMA,
            "startup must convert without a first save"
        );
        assert_eq!(selected.parent.as_deref(), Some(legacy.generation.as_str()));
        assert_eq!(selected.library_id, legacy.library_id);
        assert_eq!(selected.lease, legacy.lease);
        assert_eq!(
            manifest_entries(&package, &selected, Some(&cache)).unwrap(),
            legacy.entries
        );
        assert_eq!(
            fs::read(
                package
                    .join("generations")
                    .join(format!("{}.json", legacy.generation))
            )
            .unwrap(),
            old_bytes
        );
        for (digest, bytes) in objects {
            assert_eq!(
                fs::read(package.join("objects").join(digest)).unwrap(),
                bytes
            );
        }
        drop(converted);
        WORK.with(|work| work.set(WorkCount::default()));
        drop(
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap(),
        );
        let work = WORK.with(|work| work.get());
        assert_eq!(
            (work.inventory, work.hash_bytes),
            (0, 0),
            "converted startup must not rescan payloads"
        );
        // Exact crash window: remote HEAD durable, local authority still legacy.
        write_json_atomic(&support.join(AUTHORITY_FILE), &old_authority).unwrap();
        let resumed =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap()
                .unwrap();
        assert_eq!(resumed.status().generation, selected.generation);
        assert_eq!(
            read_json::<Authority>(&support.join(AUTHORITY_FILE))
                .unwrap()
                .cached_manifest
                .unwrap()
                .schema,
            INDEX_SCHEMA
        );
    }

    #[test]
    fn ut_pap_628_explicit_recovery_never_selects_historical_authority() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: explicit Retry/takeover/local return accepts a valid
        // historical generation and revives legacy authority or old content.
        let _environment = environment();
        for legacy_replay in [true, false] {
            for action in ["verify", "takeover", "local"] {
                let (_root, support, cache, package) = fixture();
                let (_, legacy) = legacy_fixture(&support, &cache, &package);
                let library = ProtectedLibrary::prepare_declared(
                    &cache,
                    &support,
                    Some(package.clone()),
                    "icloud",
                )
                .unwrap()
                .unwrap();
                let old_head = fs::read(package.join("HEAD")).unwrap();
                let document = cache.join("identities/me/documents/d1/document.html");
                crate::library_fs::write(&document, b"newest selected bytes").unwrap();
                library.commit().unwrap();
                let authority = fs::read(support.join(AUTHORITY_FILE)).unwrap();
                if legacy_replay {
                    publish_head(
                        &package,
                        &Head {
                            schema: PACKAGE_SCHEMA,
                            library_id: legacy.library_id.clone(),
                            generation: legacy.generation.clone(),
                            lease: legacy.lease.clone(),
                        },
                    )
                    .unwrap();
                } else {
                    fs::write(package.join("HEAD"), old_head).unwrap();
                }
                let replay = fs::read(package.join("HEAD")).unwrap();
                WORK.with(|cell| cell.set(WorkCount::default()));
                let result = match action {
                    "verify" => library.verify_and_repair().map(|_| ()),
                    "takeover" => library.take_over().map(|_| ()),
                    _ => library.return_to_local().map(|_| ()),
                };
                let work = WORK.with(|cell| cell.get());
                assert_eq!(
                    (work.inventory, work.hash_bytes),
                    (0, 0),
                    "historical refusal must precede full audit"
                );
                assert!(
                    result.is_err(),
                    "{action} accepted historical authority (legacy={legacy_replay})"
                );
                assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
                assert_eq!(fs::read(&document).unwrap(), b"newest selected bytes");
                assert_eq!(fs::read(package.join("HEAD")).unwrap(), replay);
            }
        }
    }

    #[test]
    fn ut_pap_628_selected_index_never_reactivates_legacy() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: retained legacy bytes become authority after HEAD loss,
        // corruption or replay; the fallback quietly scans every payload again.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        external_changes(
            &[(
                &cache.join("identities/me/documents/d1/document.html"),
                b"<p>kept</p>",
            )],
            &[],
        );
        let (_, legacy) = legacy_fixture(&support, &cache, &package);
        drop(
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap(),
        );
        let authority = fs::read(support.join(AUTHORITY_FILE)).unwrap();
        let selected: Authority = serde_json::from_slice(&authority).unwrap();
        let head = fs::read(package.join("HEAD")).unwrap();
        for fault in ["replay", "missing", "corrupt", "manifest"] {
            fs::write(package.join("HEAD"), &head).unwrap();
            match fault {
                "replay" => publish_head(
                    &package,
                    &Head {
                        schema: PACKAGE_SCHEMA,
                        library_id: legacy.library_id.clone(),
                        generation: legacy.generation.clone(),
                        lease: legacy.lease.clone(),
                    },
                )
                .unwrap(),
                "missing" => fs::remove_file(package.join("HEAD")).unwrap(),
                "manifest" => {
                    let generation = "corrupted-indexed-successor";
                    fs::write(
                        package
                            .join("generations")
                            .join(format!("{generation}.json")),
                        b"corrupt",
                    )
                    .unwrap();
                    publish_head(
                        &package,
                        &Head {
                            schema: INDEX_SCHEMA,
                            library_id: selected.library_id.clone(),
                            generation: generation.into(),
                            lease: selected.cached_manifest.as_ref().unwrap().lease.clone(),
                        },
                    )
                    .unwrap();
                }
                _ => fs::write(package.join("HEAD"), b"corrupt").unwrap(),
            }
            WORK.with(|work| work.set(WorkCount::default()));
            let result = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "icloud",
            );
            match result {
                Ok(Some(library)) => {
                    assert!(library.status().read_only);
                    assert_eq!(library.status().generation, selected.selected_generation);
                }
                Err(_) => {}
                Ok(None) => {
                    panic!("a damaged protected library cannot become unprotected for {fault}")
                }
            }
            let work = WORK.with(|work| work.get());
            assert_eq!(
                (work.inventory, work.hash_bytes),
                (0, 0),
                "no compatibility fallback for {fault}"
            );
            assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
        }
    }

    #[test]
    fn ut_pap_628_conversion_refuses_changed_head_before_selection() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: conversion overwrites a concurrently selected HEAD
        // or persists a successor despite a changed writer lease/generation.
        let _environment = environment();
        for fault in ["generation", "lease", "schema", "library"] {
            let (_root, support, cache, package) = fixture();
            let (_, legacy) = legacy_fixture(&support, &cache, &package);
            let authority = fs::read(support.join(AUTHORITY_FILE)).unwrap();
            let mut head: Head = read_json(&package.join("HEAD")).unwrap();
            match fault {
                "generation" => head.generation = "concurrent-successor".into(),
                "lease" => head.lease.epoch += 1,
                "schema" => head.schema = INDEX_SCHEMA,
                _ => head.library_id = "another-library".into(),
            }
            publish_head(&package, &head).unwrap();
            let bytes = fs::read(package.join("HEAD")).unwrap();
            let result = conversion::convert(
                &cache,
                &package,
                &legacy,
                &legacy.lease.device_id,
                &library_signing_key(&support).unwrap(),
            );
            assert!(
                result.unwrap_err().contains("changed during conversion"),
                "{fault}"
            );
            assert_eq!(fs::read(package.join("HEAD")).unwrap(), bytes);
            assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
        }
    }

    #[test]
    fn ut_pap_628_metadata_survives_evicted_body_without_hydration() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a metadata label hydrates HTML or marks a valid evicted
        // document corrupt; offline cached metadata unnecessarily reads remote data.
        let _environment = environment();
        for count in [8, 1024] {
            let (_root, support, cache, package) = fixture();
            let docs = cache.join("identities/metadata/documents");
            let store =
                crate::store::DocumentStore::new(docs.clone(), "12345678".repeat(8)).unwrap();
            let meta = store.create("Requested title", "plain", "").unwrap();
            for i in 1..count {
                fs::write(cache.join(format!("unrelated-{i}")), b"unrelated bytes").unwrap();
            }
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "icloud",
            )
            .unwrap()
            .unwrap();
            let body = docs.join(&meta.id).join("document.html");
            let metadata = docs.join(&meta.id).join("meta.json");
            fs::remove_file(&body).unwrap();
            WORK.with(|work| work.set(WorkCount::default()));
            assert_eq!(
                serde_json::to_value(store.read_meta(&meta.id).unwrap()).unwrap(),
                serde_json::to_value(&meta).unwrap()
            );
            assert!(!body.exists());
            let work = WORK.with(|work| work.get());
            assert_eq!((work.inventory, work.hash_bytes), (0, 0));
            assert!(work.index_reads < 64, "bounded lookup: {work:?}");
            fs::remove_file(&metadata).unwrap();
            assert_eq!(store.read_meta(&meta.id).unwrap().title, meta.title);
            assert!(!body.exists());
            let authority = library.lock_state().unwrap().authority.clone();
            library.reader.update(&authority, true);
            assert_eq!(store.read_meta(&meta.id).unwrap().title, meta.title);
            assert!(!body.exists());
            fs::remove_file(&metadata).unwrap();
            assert!(store.read_meta(&meta.id).is_err());
            assert!(!metadata.exists());
            assert!(!body.exists());
        }
    }

    #[test]
    fn ut_pap_628_conversion_refuses_corruption_and_preserves_foreign_offline_authority() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: conversion blesses corrupt source bytes or implicitly
        // takes a foreign/offline writer lease merely because startup requested it.
        let _environment = environment();
        for scenario in ["corrupt", "foreign", "offline"] {
            let (_root, support, cache, package) = fixture();
            let (mut authority, mut legacy) = legacy_fixture(&support, &cache, &package);
            if scenario == "foreign" {
                legacy.lease.device_id = "another-mac".into();
                legacy.signature = URL_SAFE_NO_PAD.encode(
                    library_signing_key(&support)
                        .unwrap()
                        .sign(&unsigned_manifest(&legacy).unwrap())
                        .to_bytes(),
                );
                write_json_atomic(
                    &package
                        .join("generations")
                        .join(format!("{}.json", legacy.generation)),
                    &legacy,
                )
                .unwrap();
                publish_head(
                    &package,
                    &Head {
                        schema: PACKAGE_SCHEMA,
                        library_id: legacy.library_id.clone(),
                        generation: legacy.generation.clone(),
                        lease: legacy.lease.clone(),
                    },
                )
                .unwrap();
                authority.cached_manifest = Some(legacy.clone());
                write_json_atomic(&support.join(AUTHORITY_FILE), &authority).unwrap();
            }
            let head = fs::read(package.join("HEAD")).unwrap();
            if scenario == "corrupt" {
                let path = package.join("objects").join(&legacy.entries[0].sha256);
                make_owner_writable(&path);
                fs::write(path, b"unauthenticated").unwrap();
            }
            let result = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                (scenario != "offline").then_some(package.clone()),
                "icloud",
            );
            if scenario == "corrupt" {
                assert!(result.is_err());
            } else {
                let library = result.unwrap().unwrap();
                assert!(library.status().read_only);
                assert_eq!(library.status().generation, legacy.generation);
            }
            assert_eq!(fs::read(package.join("HEAD")).unwrap(), head);
            assert_eq!(
                read_json::<Authority>(&support.join(AUTHORITY_FILE))
                    .unwrap()
                    .cached_manifest
                    .unwrap()
                    .schema,
                PACKAGE_SCHEMA
            );
        }
    }

    #[test]
    fn ut_pap_628_status_during_publication() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a status request or mutation check blocks on the publisher's long-held state lock.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        let library = std::sync::Arc::new(
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "icloud")
                .unwrap()
                .unwrap(),
        );
        let expected = library.status();
        let held = library.state.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = library.clone();
        let thread = std::thread::spawn(move || {
            let _ = tx.send((reader.status(), reader.permits_mutation()));
        });
        let observed = rx.recv_timeout(std::time::Duration::from_millis(150));
        drop(held);
        thread.join().unwrap();
        let (status, permitted) = observed.expect("status waited for publisher state");
        assert_eq!(status.backend, expected.backend);
        assert_eq!(status.display_location, expected.display_location);
        assert_eq!(status.library_id, expected.library_id);
        assert_eq!(status.generation, expected.generation);
        assert_eq!(status.last_verified_unix_ms, expected.last_verified_unix_ms);
        assert_eq!(status.state, expected.state);
        assert_eq!(status.repaired_entries, expected.repaired_entries);
        assert_eq!(status.quarantined_entries, expected.quarantined_entries);
        assert_eq!(status.writer_device, expected.writer_device);
        assert_eq!(status.lease_epoch, expected.lease_epoch);
        assert_eq!(status.read_only, expected.read_only);
        assert_eq!(status.error, expected.error);
        assert!(permitted);
        for unavailable in [true, false] {
            {
                let mut state = library.lock_state().unwrap();
                state.read_only = unavailable;
                state.unavailable_error = unavailable.then(|| "distinct storage refusal".into());
                state.repaired_entries = 3;
                state.quarantined_entries = 2;
                state.authority.last_verified_unix_ms = 123456;
                state.authority.lease_epoch = 7;
                state
                    .authority
                    .cached_manifest
                    .as_mut()
                    .unwrap()
                    .lease
                    .epoch = 9;
                state
                    .authority
                    .cached_manifest
                    .as_mut()
                    .unwrap()
                    .lease
                    .device_name = "Observed writer".into();
            }
            let status = library.status();
            assert_eq!(
                status.state,
                if unavailable {
                    "unavailable"
                } else {
                    "repaired"
                }
            );
            assert_eq!(status.read_only, unavailable);
            assert_eq!(library.permits_mutation(), !unavailable);
            assert_eq!(
                status.error,
                unavailable.then(|| "distinct storage refusal".into())
            );
            assert_eq!(status.repaired_entries, 3);
            assert_eq!(status.quarantined_entries, 2);
            assert_eq!(status.last_verified_unix_ms, 123456);
            assert_eq!(status.lease_epoch, 9);
            assert_eq!(status.writer_device, "Observed writer");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_628_coordinator_deadline() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a hung helper holds a publisher indefinitely or publishes after timeout was reported.
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("coordinator.sh");
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::write(&source, "distinct source bytes").unwrap();
        fs::write(&helper, "#!/bin/sh\nsleep 1\ncp \"$2\" \"$3\"\n").unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        let error = coordinated_transfer_until(
            &helper,
            "read",
            &source,
            &destination,
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("read"));
        assert!(started.elapsed() < Duration::from_millis(750));
        std::thread::sleep(Duration::from_millis(1100));
        assert!(
            !destination.exists(),
            "timed-out helper wrote after returning"
        );
        fs::write(&helper, "#!/bin/sh\ncp \"$2\" \"$3\"\n").unwrap();
        coordinated_transfer_until(
            &helper,
            "read",
            &source,
            &destination,
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&destination).unwrap(),
            "distinct source bytes"
        );
        fs::write(
            &helper,
            "#!/bin/sh\necho 'distinct coordination refusal' >&2\nexit 71\n",
        )
        .unwrap();
        let error = coordinated_transfer_until(
            &helper,
            "write",
            &source,
            &destination,
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "distinct coordination refusal");
        let error = coordinated_transfer_until(
            &root.path().join("absent"),
            "read",
            &source,
            &destination,
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_803_coordinator_stall_window() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-803
        // COUNTEREXAMPLE: a 128-object verification that keeps completing
        // objects is killed at 30 seconds in total, or a helper that has gone
        // silent is never stopped (issue #1316).
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("coordinator.sh");
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::write(&source, "distinct source bytes").unwrap();
        let stall = Duration::from_millis(500);

        // Progress every 100 ms for 2 s: four stall windows in total.
        fs::write(
            &helper,
            "#!/bin/sh\ni=0\nwhile [ $i -lt 20 ]; do echo; sleep 0.1; i=$((i+1)); done\ncp \"$2\" \"$3\"\n",
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        coordinated_transfer_until(&helper, "verify", &source, &destination, stall).unwrap();
        assert!(started.elapsed() >= Duration::from_secs(2));
        assert_eq!(
            fs::read_to_string(&destination).unwrap(),
            "distinct source bytes"
        );

        // Progress for 1 s, then silence: stopped one stall window later.
        fs::remove_file(&destination).unwrap();
        fs::write(
            &helper,
            "#!/bin/sh\ni=0\nwhile [ $i -lt 10 ]; do echo; sleep 0.1; i=$((i+1)); done\nsleep 4\ncp \"$2\" \"$3\"\n",
        )
        .unwrap();
        let started = Instant::now();
        let error =
            coordinated_transfer_until(&helper, "batch", &source, &destination, stall).unwrap_err();
        let elapsed = started.elapsed();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(error.to_string().contains("batch"));
        assert!(elapsed >= Duration::from_millis(1400), "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(2500), "{elapsed:?}");
        std::thread::sleep(Duration::from_millis(4200));
        assert!(
            !destination.exists(),
            "stopped helper wrote after returning"
        );

        // No progress at all: stopped after one stall window, as before.
        fs::write(&helper, "#!/bin/sh\nsleep 3\ncp \"$2\" \"$3\"\n").unwrap();
        let started = Instant::now();
        let error =
            coordinated_transfer_until(&helper, "read", &source, &destination, stall).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_millis(1500));
        std::thread::sleep(Duration::from_millis(3200));
        assert!(!destination.exists());
    }

    #[test]
    fn ut_pap_519_discovered_icloud_does_not_select_an_unconfigured_library() {
        // CONFORMANCE: REQ-PAP-290 / UT-PAP-519
        // COUNTEREXAMPLE: discovering an available iCloud candidate moves an
        // unconfigured Application Support library without the user's choice.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY", "0");
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);

        let library = ProtectedLibrary::prepare_from_environment(&cache, &support).unwrap();

        assert!(library.is_none());
        assert!(!support.join(AUTHORITY_FILE).exists());
        assert!(!package.exists());
        assert_eq!(
            fs::read(cache.join("identities/me/documents/d1/document.html")).unwrap(),
            b"<p>kept</p>"
        );
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
    }

    #[test]
    fn ut_pap_520_integration_regression_search_cache_boundary() {
        // CONFORMANCE: REQ-PAP-290 / UT-PAP-520
        // COUNTEREXAMPLE: disposable search segments enter protected generations, or ordinary durable data is silently excluded.
        for owner in ["profiles", "retired"] {
            for name in [
                "",
                "search-v1",
                "search-v1.rebuild-test",
                "search-v1.old-test",
                "search-catalogue-v1",
                "search-catalogue-v2",
                "search-catalogue-v2.rebuild-test",
                "search-catalogue-v2.old-test",
                "search-pending-v1",
                "search-catalogue-v2/segment",
                "search-pending-v1/token",
                "retained-proof.json",
            ] {
                let path = format!("identities/{owner}/alice/derived/{name}");
                assert!(excluded(Path::new(path.trim_end_matches('/'))), "{path}");
            }
        }
        for path in [
            "identities/profiles/alice/node.key",
            "identities/profiles/alice/documents/doc/document.html",
            "documents/derived/search-v1",
            "identities/profiles/alice/derived-retained/search-v1",
            "documents/derived/search-catalogue-v2",
        ] {
            assert!(!excluded(Path::new(path)), "{path}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_824_a_failed_move_leaves_the_app_and_its_record_in_agreement() {
        // CONFORMANCE: REQ-PAP-291 / UT-PAP-824
        // COUNTEREXAMPLE: a move fails after writing `.protected-library.json`
        // (0.15.1: the watcher timed out), the app keeps running on the local
        // library, and the next start opens the recorded authority and sets
        // the edits made since aside as outside changes (5 quarantined, the
        // document's history and change time back to the day before); or a
        // retry quarantines those edits against the older published copy.
        let _environment = environment();
        let (root, support, cache, _package) = fixture();
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        let destination = root.path().join("chosen-local");
        fs::create_dir_all(&destination).unwrap();
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &destination);
        let selected = destination.join(PACKAGE_NAME);
        let document = cache.join("identities/me/documents/d1/document.html");
        let history = cache.join("identities/me/documents/d1/history.json");
        let set_aside = || -> Vec<String> {
            fs::read_dir(support.join("Library Recovery"))
                .map(|entries| {
                    entries
                        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                        .filter(|name| !name.starts_with("Verified-"))
                        .collect()
                })
                .unwrap_or_default()
        };
        let handle = ProtectedLibraryHandle::new(&cache, &support, None);

        // The 0.15.1 failure, a watcher that never starts, now fails the move
        // before anything is published or recorded.
        crate::library_fs::fail_watcher_start(&fs::canonicalize(&cache).unwrap());
        let error = handle.migrate_to_folder(&destination).unwrap_err();
        assert!(
            error.contains("cannot watch the library for changes"),
            "{error}"
        );
        assert!(!support.join(AUTHORITY_FILE).exists());
        assert!(!selected.join("HEAD").exists(), "nothing was published");
        assert_eq!(handle.status().state, "local");

        // A failure right after the authority was recorded takes it back.
        FAIL_AFTER_AUTHORITY.with(|fail| fail.set(true));
        let error = handle.migrate_to_folder(&destination).unwrap_err();
        assert!(error.contains("after recording its authority"), "{error}");
        assert!(
            !support.join(AUTHORITY_FILE).exists(),
            "the record is taken back"
        );
        assert!(handle.active().unwrap().is_none());
        assert_eq!(handle.status().state, "local");

        // The owner keeps working, then Papyrus starts again: the local
        // library, every edit present, nothing set aside.
        fs::write(&document, b"<p>edited after the failed move</p>").unwrap();
        fs::write(&history, b"[\"edited after the failed move\"]").unwrap();
        assert!(ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .is_none());
        assert_eq!(
            fs::read(&document).unwrap(),
            b"<p>edited after the failed move</p>"
        );
        assert_eq!(set_aside(), Vec::<String>::new());

        // The retry resumes this Mac's unfinished move from what the library
        // holds now, and the next start from the record repairs nothing.
        let moved = handle.migrate_to_folder(&destination).unwrap();
        assert_eq!(moved.state, "protected");
        assert_eq!((moved.repaired_entries, moved.quarantined_entries), (0, 0));
        let manifest = verified_head(&selected, Some(&moved.library_id), None).unwrap();
        let entries = manifest_entries(&selected, &manifest, Some(&cache)).unwrap();
        for (path, bytes) in [
            (
                "identities/me/documents/d1/document.html",
                &b"<p>edited after the failed move</p>"[..],
            ),
            (
                "identities/me/documents/d1/history.json",
                &b"[\"edited after the failed move\"]"[..],
            ),
        ] {
            let entry = entries.iter().find(|entry| entry.path == path).unwrap();
            assert_eq!(
                entry.length,
                bytes.len() as u64,
                "{path} is published as edited"
            );
        }
        assert_eq!(set_aside(), Vec::<String>::new());
        let relaunched = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let status = relaunched.status();
        assert_eq!(status.generation, moved.generation);
        assert_eq!(
            (status.repaired_entries, status.quarantined_entries),
            (0, 0)
        );
        assert_eq!(
            fs::read(&document).unwrap(),
            b"<p>edited after the failed move</p>"
        );
        assert_eq!(
            fs::read(&history).unwrap(),
            b"[\"edited after the failed move\"]"
        );
        assert_eq!(set_aside(), Vec::<String>::new());
        drop(relaunched);
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_808_catch_up_stage_reaches_startup_and_move() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-808
        // COUNTEREXAMPLE: startup shows "Comparing this library with its last
        // verified copy…" while it catches up, or a move shows the finished
        // copy's 100 % for as long as the catch-up takes.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        drop(
            ProtectedLibrary::prepare_from_environment(&cache, &support)
                .unwrap()
                .unwrap(),
        );
        assert!(support.join(".papyrus-library-event-cursor").exists());
        crate::library_fs::hold_watcher_start(
            &fs::canonicalize(&cache).unwrap(),
            Duration::from_millis(1600),
        );
        let phases = std::sync::Arc::new(Mutex::new(Vec::<MoveProgress>::new()));
        {
            let phases = phases.clone();
            progress::observe(move |snapshot| phases.lock().unwrap().push(snapshot.clone()));
        }
        std::env::set_var("PAPYRUS_STARTUP_ID", "0123456789abcdef0123456789abcdef");
        startup::WRITTEN.lock().unwrap().clear();
        let operation = progress::Operation::start(Default::default()).unwrap();
        let reopened = ProtectedLibrary::prepare_from_environment(&cache, &support);
        drop(operation);
        progress::stop_observing();
        std::env::remove_var("PAPYRUS_STARTUP_ID");
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        assert!(reopened.unwrap().is_some());

        let stages: Vec<_> = startup::WRITTEN.lock().unwrap().clone();
        assert_eq!(
            stages,
            vec![
                serde_json::json!({"stage":"checking","completed":null,"total":null}),
                serde_json::json!({"stage":"catching-up","completed":null,"total":null}),
                serde_json::json!({"stage":"ready","completed":null,"total":null}),
            ]
        );
        let catching_up: Vec<_> = phases
            .lock()
            .unwrap()
            .iter()
            .filter(|snapshot| snapshot.phase == "catching-up")
            .cloned()
            .collect();
        assert_eq!(catching_up.len(), 1);
        assert_eq!(catching_up[0].total_objects, None);
        assert_eq!(catching_up[0].percentage, None);
        assert_eq!(catching_up[0].completed_objects, 0);
        assert_eq!(catching_up[0].outcome, "running");
    }

    #[test]
    fn ut_pap_519_recorded_cloud_authority_never_falls_back_to_empty_local_data() {
        // CONFORMANCE: REQ-PAP-290 / UT-PAP-519
        // COUNTEREXAMPLE: a missing iCloud container aborts into a blank/new
        // library instead of opening the last authenticated cache read-only.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let _library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        let offline = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let status = offline.status();
        assert_eq!(status.state, "unavailable");
        assert!(status.read_only);
        assert!(!offline.permits_mutation());
        assert_eq!(
            fs::read(cache.join("identities/me/documents/d1/document.html")).unwrap(),
            b"<p>kept</p>"
        );
        assert!(status
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no empty fallback")));

        external_changes(
            &[(
                &cache.join("identities/me/documents/d1/document.html"),
                b"<p>changed outside Papyrus</p>",
            )],
            &[],
        );
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-519
        // COUNTEREXAMPLE: offline startup scans all payloads or an accessed tampered
        // cache file is returned/fetched despite the unavailable storage boundary.
        let offline = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert!(offline.status().read_only);
        let error = crate::library_fs::read(cache.join("identities/me/documents/d1/document.html"))
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not match the last authenticated generation"));
    }

    #[test]
    fn ut_pap_520_policy_keeps_identity_and_excludes_machine_cache() {
        // CONFORMANCE: REQ-PAP-290 / UT-PAP-520
        // COUNTEREXAMPLE: identity is omitted or rebuildable model cache is uploaded.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        fs::create_dir_all(cache.join("models")).unwrap();
        fs::write(cache.join("models/large.gguf"), b"cache").unwrap();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let manifest = verified_head(&package, None, None).unwrap();
        let entries = manifest_entries(&package, &manifest, None).unwrap();
        assert!(entries
            .iter()
            .any(|e| e.path.ends_with("document.html") && e.role == "identity"));
        assert!(!entries.iter().any(|e| e.path.contains("large.gguf")));
        drop(library);
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_520_plugin_runtime_roots_preserve_durable_neighbors() {
        // CONFORMANCE: REQ-PAP-290 / UT-PAP-520
        // COUNTEREXAMPLE: uv cache links block migration, or excluding any
        // directory named cache silently drops plugin-owned durable data.
        use std::os::unix::fs::symlink;
        let (_root, _support, cache, _package) = fixture();
        let server = cache.join("plugin-data/install/servers/springer-nature");
        for name in ["cache", "tmp"] {
            let runtime = server.join(name);
            fs::create_dir_all(&runtime).unwrap();
            fs::write(runtime.join("ordinary"), b"local-runtime").unwrap();
            symlink("ordinary", runtime.join("link")).unwrap();
            symlink("missing", runtime.join("dangling")).unwrap();
        }
        let durable = [
            "plugin-data/install/state.json",
            "plugin-data/install/cache/owned",
            "plugin-data/install/servers/springer-nature/home/owned",
            "plugin-data/install/servers/springer-nature/config/owned",
            "plugin-data/install/servers/springer-nature/data/owned",
            "plugin-data/install/servers/springer-nature/data/cache/owned",
            "plugin-data/install/servers/springer-nature/cache-other/owned",
            "other/install/servers/springer-nature/cache/owned",
            "plugin-data/install/other/springer-nature/tmp/owned",
        ];
        for relative in durable {
            let path = cache.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"durable").unwrap();
            assert!(!excluded(Path::new(relative)), "{relative}");
        }
        let mut paths = Vec::new();
        collect_files(&cache, &cache, &mut paths).unwrap();
        assert_eq!(paths.len(), durable.len() + 1);
        for relative in durable {
            assert!(paths.contains(&PathBuf::from(relative)), "{relative}");
        }
        for name in ["cache", "tmp"] {
            let runtime = server.join(name);
            assert_eq!(
                fs::read(runtime.join("ordinary")).unwrap(),
                b"local-runtime"
            );
            assert_eq!(
                fs::read_link(runtime.join("link")).unwrap(),
                Path::new("ordinary")
            );
            assert_eq!(
                fs::read_link(runtime.join("dangling")).unwrap(),
                Path::new("missing")
            );
        }
        let bad = "plugin-data/install/servers/springer-nature/data/unsafe";
        symlink("owned", cache.join(bad)).unwrap();
        let error = collect_files(&cache, &cache, &mut Vec::new()).unwrap_err();
        assert_eq!(
            error,
            format!("symbolic link is not valid durable library data: {bad}")
        );
    }

    #[cfg(unix)]
    #[test]
    fn it_pap_199_plugin_runtime_survives_generation_reopen_and_repair() {
        // CONFORMANCE: REQ-PAP-290 / IT-PAP-199
        // COUNTEREXAMPLE: plugin runtime is uploaded or quarantined, durable
        // settings fail to restore, or a durable symlink advances HEAD.
        use std::os::unix::fs::symlink;
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        let server = cache.join("plugin-data/install/servers/springer-nature");
        for name in ["cache", "tmp"] {
            fs::create_dir_all(server.join(name)).unwrap();
            fs::write(server.join(name).join("local"), b"runtime").unwrap();
            symlink("missing", server.join(name).join("link")).unwrap();
        }
        for name in ["home", "config", "data"] {
            fs::create_dir_all(server.join(name)).unwrap();
            fs::write(server.join(name).join("saved"), name).unwrap();
        }
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap()
                .unwrap();
        // CONFORMANCE: REQ-PAP-291 / IT-PAP-199
        // COUNTEREXAMPLE: authority selects a different package or a generation
        // that was not reopened and verified before the migration completed.
        let initialized = verified_head(&package, None, None).unwrap();
        let authority: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
        assert_eq!(authority.package, package);
        assert_eq!(authority.selected_generation, initialized.generation);
        assert_eq!(library.status().generation, initialized.generation);
        let before = library.status().generation;
        crate::library_fs::write(server.join("data/saved"), b"new-data").unwrap();
        library.commit().unwrap();
        let manifest = verified_head(&package, None, None).unwrap();
        assert_ne!(manifest.generation, before);
        let entries = manifest_entries(&package, &manifest, Some(&cache)).unwrap();
        assert_eq!(entries.len(), 4);
        for (name, bytes) in [
            ("home", b"home".as_slice()),
            ("config", b"config".as_slice()),
            ("data", b"new-data".as_slice()),
        ] {
            let relative = format!("plugin-data/install/servers/springer-nature/{name}/saved");
            let entries = manifest_entries(&package, &manifest, Some(&cache)).unwrap();
            let entry = entries.iter().find(|entry| entry.path == relative).unwrap();
            assert_eq!(entry.length, bytes.len() as u64);
            assert_eq!(
                fs::read(package.join("objects").join(&entry.sha256)).unwrap(),
                bytes
            );
        }
        verify_cache_exact(&cache, &manifest).unwrap();
        // Historical manifests can contain runtime files that the old policy
        // uploaded. Current runtime bytes remain local, even when they differ.
        let mut historical = manifest.clone();
        historical.schema = PACKAGE_SCHEMA;
        historical.index_root = None;
        historical.entries = entries.clone();
        for name in ["cache", "tmp"] {
            let mut entry = entries[0].clone();
            entry.path = format!("plugin-data/install/servers/springer-nature/{name}/local");
            historical.entries.push(entry);
        }
        verify_cache_exact(&cache, &historical).unwrap();
        assert_eq!(
            materialize(&cache, &support, &package, &historical).unwrap(),
            (0, 0)
        );
        for name in ["cache", "tmp"] {
            assert_eq!(
                fs::read(server.join(name).join("local")).unwrap(),
                b"runtime"
            );
        }
        drop(library);
        let reopened =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap()
                .unwrap();
        assert_eq!(reopened.status().generation, manifest.generation);
        assert_eq!(reopened.status().state, "protected");
        external_changes(&[(&server.join("data/saved"), b"outside-change")], &[]);
        let (repaired, quarantined) = materialize(&cache, &support, &package, &manifest).unwrap();
        assert_eq!((repaired, quarantined), (1, 1));
        assert_eq!(fs::read(server.join("data/saved")).unwrap(), b"new-data");
        verify_cache_exact(&cache, &manifest).unwrap();
        for name in ["cache", "tmp"] {
            assert_eq!(
                fs::read(server.join(name).join("local")).unwrap(),
                b"runtime"
            );
            assert_eq!(
                fs::read_link(server.join(name).join("link")).unwrap(),
                Path::new("missing")
            );
        }
        symlink("saved", server.join("data/unsafe")).unwrap();
        reopened
            .journal
            .record(Path::new(
                "plugin-data/install/servers/springer-nature/data/unsafe",
            ))
            .unwrap();
        assert!(reopened
            .commit()
            .unwrap_err()
            .contains("symbolic link is not valid durable library data"));
        assert_eq!(
            verified_head(&package, None, None).unwrap().generation,
            manifest.generation
        );
    }

    #[test]
    fn ut_pap_522_migration_publishes_before_authority_and_retires_recovery() {
        // CONFORMANCE: REQ-PAP-291 / UT-PAP-522
        // COUNTEREXAMPLE: authority selects an incomplete destination,
        // migration loses the durable cache, omits the visible notice, or
        // leaves an obsolete recovery package after authority is durable.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert!(support.join(AUTHORITY_FILE).is_file());
        assert!(package.join("HEAD").is_file());
        assert_eq!(
            fs::read(cache.join("identities/me/documents/d1/document.html")).unwrap(),
            b"<p>kept</p>"
        );
        assert_eq!(library.status().state, "protected");
        assert_eq!(
            fs::read_to_string(package.parent().unwrap().join(NOTICE_NAME)).unwrap(),
            NOTICE_CONTENT
        );
        let recovery = support.join("Library Recovery").join(format!(
            "Verified-{}.papyruslibrary",
            library.status().library_id
        ));
        assert!(!recovery.exists());
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_521_interrupted_initial_package_resumes_without_replacing_its_identity() {
        // CONFORMANCE: REQ-PAP-291 / UT-PAP-521
        // COUNTEREXAMPLE: a launch interrupted after package initialization
        // permanently refuses the non-empty destination or silently starts a
        // different library identity instead of resuming verified migration.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        initialize_package(&package, "resumed-library").unwrap();
        fs::write(package.join("objects/interrupted-part"), b"partial").unwrap();
        assert!(!package.join("HEAD").exists());
        assert!(!support.join(AUTHORITY_FILE).exists());

        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(library.status().library_id, "resumed-library");
        assert!(package.join("HEAD").is_file());
        assert!(support.join(AUTHORITY_FILE).is_file());
        assert_eq!(
            fs::read(cache.join("identities/me/documents/d1/document.html")).unwrap(),
            b"<p>kept</p>"
        );
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_524_commit_and_relaunch_select_the_complete_new_generation() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-524
        // COUNTEREXAMPLE: a completed mutation exists only in cache, HEAD
        // names a partial generation, immutable package bytes remain writable,
        // or the managed package remains ordinarily visible on macOS.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        fs::write(cache.join("stable.txt"), b"unchanged object").unwrap();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let old = library.status().generation;
        let old_manifest = verified_head(&package, None, None).unwrap();
        let old_manifest_path = package
            .join("generations")
            .join(format!("{}.json", old_manifest.generation));
        let stable_object = manifest_entries(&package, &old_manifest, Some(&cache))
            .unwrap()
            .iter()
            .find(|entry| entry.path == "stable.txt")
            .map(|entry| package.join("objects").join(&entry.sha256))
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&old_manifest_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o400
            );
            assert_eq!(
                fs::metadata(&stable_object).unwrap().permissions().mode() & 0o777,
                0o400
            );
            assert_eq!(
                fs::metadata(package.join("HEAD"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            fs::set_permissions(&stable_object, fs::Permissions::from_mode(0o600)).unwrap();
        }
        #[cfg(target_os = "macos")]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let package_path = CString::new(package.as_os_str().as_bytes()).unwrap();
            let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
            assert_eq!(
                unsafe { libc::lstat(package_path.as_ptr(), &mut metadata) },
                0
            );
            assert_ne!(metadata.st_flags & libc::UF_HIDDEN, 0);
        }
        crate::library_fs::write(
            cache.join("identities/me/documents/d1/document.html"),
            b"<p>new</p>",
        )
        .unwrap();
        library.commit().unwrap();
        let new = library.status().generation;
        assert_ne!(old, new);
        // Unchanged artifacts are re-audited only at the explicit full boundary.
        library.verify_and_repair().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let new_manifest_path = package.join("generations").join(format!("{new}.json"));
            assert_eq!(
                fs::metadata(&new_manifest_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o400
            );
            assert_eq!(
                fs::metadata(&stable_object).unwrap().permissions().mode() & 0o777,
                0o400
            );
            assert_eq!(
                fs::metadata(package.join("HEAD"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        drop(library);
        external_changes(
            &[(
                &cache.join("identities/me/documents/d1/document.html"),
                b"outside",
            )],
            &[],
        );
        let relaunched = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(relaunched.status().generation, new);
        assert_eq!(
            fs::read(cache.join("identities/me/documents/d1/document.html")).unwrap(),
            b"<p>new</p>"
        );
        assert_eq!(relaunched.status().repaired_entries, 1);
        assert_eq!(relaunched.status().quarantined_entries, 1);
        #[cfg(target_os = "macos")]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let package_path = CString::new(package.as_os_str().as_bytes()).unwrap();
            let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
            assert_eq!(
                unsafe { libc::lstat(package_path.as_ptr(), &mut metadata) },
                0
            );
            assert_ne!(metadata.st_flags & libc::UF_HIDDEN, 0);
        }
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_524_head_publish_reasserts_hidden_package_flag() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-524
        // COUNTEREXAMPLE: iCloud File Provider clears the package flag while
        // publishing HEAD and Papyrus reports a protected generation without
        // restoring the package's hidden presentation.
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let head: Head = read_json(&package.join("HEAD")).unwrap();
        let package_path = CString::new(package.as_os_str().as_bytes()).unwrap();
        publish_head(&package, &head).unwrap();
        remove_storage_notice(&package).unwrap();
        let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::lstat(package_path.as_ptr(), &mut metadata) },
            0
        );
        assert_eq!(
            unsafe { libc::chflags(package_path.as_ptr(), metadata.st_flags & !libc::UF_HIDDEN) },
            0
        );

        ensure_storage_notice_and_protect(&package).unwrap();

        let mut published: libc::stat = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::lstat(package_path.as_ptr(), &mut published) },
            0
        );
        assert_ne!(published.st_flags & libc::UF_HIDDEN, 0);
        drop(library);
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_524_relaunch_keeps_the_recorded_legacy_package_path() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-524
        // COUNTEREXAMPLE: after an upgrade changes the newly discovered iCloud
        // candidate to the dot-prefixed name, relaunch rejects or silently
        // replaces the exact legacy package recorded by authority.
        let _environment = environment();
        let root = tempfile::tempdir().unwrap();
        let support = root.path().join("support");
        let cache = support.join("data");
        let container = root.path().join("iCloud/Documents");
        let legacy = container.join(LEGACY_PACKAGE_NAME);
        let current_candidate = container.join(PACKAGE_NAME);
        fs::create_dir_all(cache.join("documents/d1")).unwrap();
        fs::write(cache.join("documents/d1/document.html"), b"<p>legacy</p>").unwrap();
        fs::create_dir_all(&container).unwrap();
        std::env::set_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY", "1");
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &legacy);

        let first = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let first_generation = first.status().generation;
        drop(first);
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &current_candidate);

        let relaunched = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(relaunched.package_path().unwrap(), legacy);
        assert_eq!(relaunched.status().generation, first_generation);
        assert!(legacy.exists());
        assert!(!current_candidate.exists());

        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
    }

    #[test]
    fn ut_pap_525_corrupt_protected_object_is_never_materialized() {
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-525
        // COUNTEREXAMPLE: a same-path object changed outside Papyrus becomes trusted truth.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let manifest = verified_head(&package, None, None).unwrap();
        let object = package
            .join("objects")
            .join(&manifest_entries(&package, &manifest, Some(&cache)).unwrap()[0].sha256);
        make_owner_writable(&object);
        external_changes(
            &[(&object, b"tampered")],
            &[&cache.join("identities/me/documents/d1/document.html")],
        );
        drop(library);
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-525
        // COUNTEREXAMPLE: recovery admits tampered bytes or permits writes.
        let recovery = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert!(recovery.status().read_only);
        assert!(recovery
            .status()
            .error
            .as_deref()
            .unwrap()
            .contains("failed verification"));
        assert!(
            crate::library_fs::read(cache.join("identities/me/documents/d1/document.html"))
                .is_err()
        );
        assert!(recovery
            .verify_and_repair()
            .unwrap_err()
            .contains("failed verification"));
        assert_eq!(fs::read(&object).unwrap(), b"tampered");
        assert_eq!(recovery.status().generation, manifest.generation);
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_628_move_uses_complete_authenticated_source() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a move omits an evicted file, authenticates outside
        // cache bytes, loses an enrolled edit, or mutates a read-only destination.
        let _environment = environment();
        let (root, support, cache, package) = fixture();
        fs::write(cache.join("second"), b"second selected").unwrap();
        fs::write(cache.join("edited"), b"old").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let destination = root.path().join("destination");
        fs::create_dir(&destination).unwrap();
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path());
        external_changes(
            &[(&cache.join("second"), b"outside")],
            &[&cache.join("identities/me/documents/d1/document.html")],
        );
        crate::library_fs::write(cache.join("edited"), b"enrolled edit").unwrap();
        library.migrate_to_folder(&destination).unwrap();
        let target = destination.join(PACKAGE_NAME);
        let manifest = verified_head(&target, None, None).unwrap();
        let entries = manifest_entries(&target, &manifest, Some(&cache)).unwrap();
        for (path, bytes) in [
            (
                "identities/me/documents/d1/document.html",
                b"<p>kept</p>".as_slice(),
            ),
            ("second", b"second selected"),
            ("edited", b"enrolled edit"),
        ] {
            let entry = entries
                .iter()
                .find(|e| e.path == path)
                .expect("selected path survives a move");
            assert_eq!(entry.length, bytes.len() as u64);
            assert_eq!(
                fs::read(target.join("objects").join(&entry.sha256)).unwrap(),
                bytes
            );
            assert_eq!(fs::read(cache.join(path)).unwrap(), bytes);
        }
        library.lock_state().unwrap().read_only = true;
        let refused = root.path().join("refused");
        fs::create_dir(&refused).unwrap();
        assert!(library.migrate_to_folder(&refused).is_err());
        assert!(!refused.join(PACKAGE_NAME).exists());
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    }

    #[test]
    fn ut_pap_526_unique_verified_head_repairs_and_quarantine_is_lossless() {
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-526
        // COUNTEREXAMPLE: Papyrus deletes outside bytes, leaves the damaged
        // cache selected, or reports a repair without retaining exact evidence.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        drop(library);
        let document = cache.join("identities/me/documents/d1/document.html");
        let extra = cache.join("identities/me/documents/d1/outside.txt");
        external_changes(
            &[
                (&document, b"outside replacement"),
                (&extra, b"outside addition"),
            ],
            &[],
        );

        let repaired = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&document).unwrap(), b"<p>kept</p>");
        assert!(!extra.exists());
        assert_eq!(repaired.status().repaired_entries, 1);
        assert_eq!(repaired.status().quarantined_entries, 2);
        let recovery = support.join("Library Recovery");
        let run = fs::read_dir(&recovery)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("report.json").is_file())
            .unwrap();
        assert_eq!(
            fs::read(run.join("identities/me/documents/d1/document.html")).unwrap(),
            b"outside replacement"
        );
        assert_eq!(
            fs::read(run.join("identities/me/documents/d1/outside.txt")).unwrap(),
            b"outside addition"
        );
        let report: serde_json::Value = read_json(&run.join("report.json")).unwrap();
        let paths = report["quarantined"].as_array().unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths
            .iter()
            .any(|path| path == "identities/me/documents/d1/document.html"));
        assert!(paths
            .iter()
            .any(|path| path == "identities/me/documents/d1/outside.txt"));
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_523_every_manifest_field_is_covered_by_ed25519() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-523
        // COUNTEREXAMPLE: parseable manual JSON with a changed creation time remains trusted.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let generation = library.status().generation;
        drop(library);
        let path = package
            .join("generations")
            .join(format!("{generation}.json"));
        let mut manifest: Manifest = read_json(&path).unwrap();
        manifest.created_unix_ms += 1;
        write_json_atomic(&path, &manifest).unwrap();
        // Ordinary unchanged access trusts its already authenticated local root.
        // Full Verify must reopen the remote manifest and authenticate it again.
        let error = verify_manifest_signature(&manifest, None).unwrap_err();
        assert!(error.contains("signature failed verification"), "{error}");
        let reopened = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let before = reopened.status().generation;
        let error = reopened.verify_and_repair().unwrap_err();
        assert!(error.contains("signature failed verification"), "{error}");
        assert_eq!(reopened.status().generation, before);
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[cfg(unix)]
    #[test]
    fn it_pap_199_cloud_bytes_cross_the_declared_native_helper() {
        // CONFORMANCE: REQ-PAP-290 / IT-PAP-199
        // COUNTEREXAMPLE: a declared helper is ignored and Rust writes the cloud package directly.
        use std::os::unix::fs::PermissionsExt;
        let _environment = environment();
        let (root, support, cache, package) = fixture();
        let helper = root.path().join("coordinator");
        let log = root.path().join("operations");
        fs::write(&helper, format!(r#"#!/usr/bin/env python3
import sys,json,shutil,hashlib,os
op,source,destination=sys.argv[1:]
with open({:?},'a') as log: log.write(op+'\n')
if op=='verify':
    transfers=json.load(open(source))
    assert len(transfers)<=128
    for transfer in transfers:
        data=open(transfer['source'],'rb').read()
        assert len(data)==transfer['length'] and hashlib.sha256(data).hexdigest()==transfer['sha256']
    json.dump(dict(completed=len(transfers),total=len(transfers)),open(destination,'w'))
elif op=='batch':
    transfers=json.load(open(source))
    assert len(transfers)<=128
    for transfer in transfers:
        os.makedirs(os.path.dirname(transfer['destination']),exist_ok=True)
        shutil.copyfile(transfer['source'],transfer['destination'])
        data=open(transfer['destination'],'rb').read()
        assert len(data)==transfer['length'] and hashlib.sha256(data).hexdigest()==transfer['sha256']
    json.dump(dict(completed=len(transfers),total=len(transfers)),open(destination,'w'))
else: shutil.copyfile(source,destination)
"#, log.to_str().unwrap())).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", &helper);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(library.status().state, "protected");
        let operations = fs::read_to_string(log).unwrap();
        assert!(operations.lines().any(|line| line == "write"));
        assert!(operations.lines().any(|line| line == "read"));
        assert!(operations.lines().any(|line| line == "batch"));
        assert!(operations.lines().any(|line| line == "verify"));
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn it_pap_200_head_published_before_authority_resumes_then_retires_recoveries() {
        // CONFORMANCE: REQ-PAP-291 / IT-PAP-200
        // COUNTEREXAMPLE: a crash after cloud HEAD publication starts a new
        // identity, loses the legacy bytes, lets an older valid local recovery
        // block adopting the selected newer generation, or leaves either
        // same-library recovery behind after authority becomes durable.
        let _environment = environment();
        let (_root, support, cache, package) = fixture();
        fs::create_dir_all(&support).unwrap();
        let signing_key = library_signing_key(&support).unwrap();
        let (device_id, _) = device_identity(&support).unwrap();
        initialize_package(&package, "interrupted-library").unwrap();
        let lease = Lease {
            device_id,
            device_name: "First Mac".into(),
            epoch: 1,
            expires_unix_ms: lease_expiry(),
        };
        let published = publish(
            &cache,
            &package,
            "interrupted-library",
            None,
            &lease,
            &signing_key,
        )
        .unwrap();
        assert!(package.join("HEAD").is_file());
        assert!(!support.join(AUTHORITY_FILE).exists());
        retain_local_recovery(&support, &package, &published).unwrap();
        fs::write(
            cache.join("identities/me/documents/d1/document.html"),
            b"<p>newer</p>",
        )
        .unwrap();
        let newer = publish(
            &cache,
            &package,
            "interrupted-library",
            Some(&published.generation),
            &lease,
            &signing_key,
        )
        .unwrap();
        assert_ne!(newer.generation, published.generation);

        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let resumed = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(resumed.status().library_id, "interrupted-library");
        assert_eq!(resumed.status().generation, newer.generation);
        assert!(!resumed.status().read_only);
        assert_eq!(
            fs::read(cache.join("identities/me/documents/d1/document.html")).unwrap(),
            b"<p>newer</p>"
        );
        let recovery = support
            .join("Library Recovery")
            .join("Verified-interrupted-library.papyruslibrary");
        let newer_recovery = support.join("Library Recovery").join(format!(
            "Verified-interrupted-library-{}.papyruslibrary",
            newer.generation
        ));
        assert!(!recovery.exists());
        assert!(!newer_recovery.exists());
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[cfg(unix)]
    #[test]
    fn it_pap_201_every_durable_role_commits_together_and_refusal_restores_head() {
        // CONFORMANCE: REQ-PAP-292 / IT-PAP-201
        // COUNTEREXAMPLE: a document reaches the protected head while trust,
        // conversation, publication, or plugin durable state stays behind; or
        // a refused coordinated write leaves the unprotected cache selected.
        use std::os::unix::fs::PermissionsExt;

        let _environment = environment();
        let (root, support, cache, package) = fixture();
        let roles = [
            ("identities/me/trust.json", b"trust-v1".as_slice()),
            ("conversations/c1.json", b"conversation-v1".as_slice()),
            ("published/p1.html", b"publication-v1".as_slice()),
            ("plugins/example/state.json", b"plugin-v1".as_slice()),
        ];
        for (relative, bytes) in roles {
            let path = cache.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let before = library.status().generation;
        for relative in [
            "identities/me/trust.json",
            "conversations/c1.json",
            "published/p1.html",
            "plugins/example/state.json",
        ] {
            crate::library_fs::write(cache.join(relative), format!("{relative}-v2")).unwrap();
        }
        library.commit().unwrap();
        let after = library.status().generation;
        assert_ne!(after, before);
        let manifest = verified_head(&package, None, None).unwrap();
        assert_eq!(manifest.generation, after);
        for (relative, role) in [
            ("identities/me/trust.json", "identity"),
            ("conversations/c1.json", "library"),
            ("published/p1.html", "publication"),
            ("plugins/example/state.json", "plugin-durable"),
        ] {
            let entries = manifest_entries(&package, &manifest, Some(&cache)).unwrap();
            let entry = entries
                .iter()
                .find(|entry| entry.path == relative)
                .unwrap_or_else(|| panic!("missing {relative}"));
            assert_eq!(entry.role, role, "role for {relative}");
            assert_eq!(
                fs::read(package.join("objects").join(&entry.sha256)).unwrap(),
                format!("{relative}-v2").as_bytes()
            );
        }

        let helper = root.path().join("refusing-coordinator");
        fs::write(
            &helper,
            "#!/bin/sh\nif [ \"$1\" != read ]; then echo coordinated-refusal >&2; exit 9; fi\ncp \"$2\" \"$3\"\n",
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        crate::library_fs::write(cache.join("published/p1.html"), b"unprotected-change").unwrap();
        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", &helper);
        let error = library.commit().unwrap_err();
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
        assert!(error.contains("coordinated-refusal"), "{error}");
        assert_eq!(library.status().generation, after);
        assert_eq!(
            fs::read(cache.join("published/p1.html")).unwrap(),
            b"published/p1.html-v2"
        );
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn it_pap_202_startup_repairs_cache_and_preserves_invalid_cloud_evidence() {
        // CONFORMANCE: REQ-PAP-293 / IT-PAP-202
        // COUNTEREXAMPLE: an externally changed cache becomes authoritative,
        // quarantine omits its exact bytes, or a damaged protected object is
        // silently repaired or deleted.
        let _environment = environment();
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-202
        // COUNTEREXAMPLE: an in-process write is suppressed as our own native
        // event and never exercises an actual outside-cache modification.
        let (_root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let initial = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        drop(initial);
        let document = cache.join("identities/me/documents/d1/document.html");
        let inserted = cache.join("outside.txt");
        external_changes(
            &[
                (&document, b"outside-cache-change"),
                (&inserted, b"outside-insertion"),
            ],
            &[],
        );
        let repaired = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&document).unwrap(), b"<p>kept</p>");
        assert!(!inserted.exists());
        assert_eq!(repaired.status().repaired_entries, 1);
        assert_eq!(repaired.status().quarantined_entries, 2);
        let recovery_run = fs::read_dir(support.join("Library Recovery"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.join("outside.txt").is_file())
            .expect("quarantine with the inserted bytes");
        assert_eq!(
            fs::read(recovery_run.join("outside.txt")).unwrap(),
            b"outside-insertion"
        );
        drop(repaired);

        let manifest = verified_head(&package, None, None).unwrap();
        let object = package
            .join("objects")
            .join(&manifest_entries(&package, &manifest, Some(&cache)).unwrap()[0].sha256);
        make_owner_writable(&object);
        external_changes(&[(&object, b"damaged-cloud-evidence")], &[&document]);
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-202
        // COUNTEREXAMPLE: recovery serves corrupt content or silently accepts
        // a damaged protected object while presenting a writable library.
        let recovery = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert!(recovery.status().read_only);
        assert!(recovery
            .status()
            .error
            .as_deref()
            .unwrap()
            .contains("failed verification"));
        assert!(crate::library_fs::read(&document).is_err());
        assert!(recovery
            .verify_and_repair()
            .unwrap_err()
            .contains("failed verification"));
        assert_eq!(recovery.status().generation, manifest.generation);
        assert_eq!(fs::read(&object).unwrap(), b"damaged-cloud-evidence");
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn it_pap_203_two_devices_and_custom_location_keep_status_and_authority_coherent() {
        // CONFORMANCE: REQ-PAP-294, REQ-PAP-295 / IT-PAP-203
        // COUNTEREXAMPLE: a second device edits before takeover, stale work
        // replaces the verified head, an invalid location changes authority,
        // or a verified custom folder is still displayed as iCloud.
        let _environment = environment();
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("iCloud/.Papyrus Library.papyruslibrary");
        let support_one = root.path().join("first");
        let cache_one = support_one.join("data");
        fs::create_dir_all(&cache_one).unwrap();
        fs::write(cache_one.join("document.html"), b"first").unwrap();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        std::env::set_var("PAPYRUS_DEVICE_NAME", "First Mac");
        let first = ProtectedLibrary::prepare_from_environment(&cache_one, &support_one)
            .unwrap()
            .unwrap();
        let first_status = first.status();
        assert_eq!(first_status.backend, "Papyrus iCloud");
        assert_eq!(first_status.writer_device, "First Mac");
        assert_eq!(first_status.lease_epoch, 1);
        assert!(!first_status.read_only);

        let support_two = root.path().join("second");
        let cache_two = support_two.join("data");
        std::env::set_var("PAPYRUS_DEVICE_NAME", "Second Mac");
        let second = ProtectedLibrary::prepare_from_environment(&cache_two, &support_two)
            .unwrap()
            .unwrap();
        let waiting = second.status();
        assert_eq!(waiting.library_id, first_status.library_id);
        assert_eq!(waiting.generation, first_status.generation);
        assert_eq!(waiting.writer_device, "First Mac");
        assert_eq!(waiting.lease_epoch, 1);
        assert!(waiting.read_only);
        assert!(!second.permits_mutation());

        let taken = second.take_over().unwrap();
        assert_eq!(taken.library_id, first_status.library_id);
        assert_eq!(taken.writer_device, "Second Mac");
        assert_eq!(taken.lease_epoch, 2);
        assert!(!taken.read_only);
        crate::library_fs::write(cache_one.join("document.html"), b"stale-first-mac").unwrap();
        assert!(first.commit().unwrap_err().contains("Second Mac owns"));
        assert_eq!(fs::read(cache_one.join("document.html")).unwrap(), b"first");
        drop(first);
        std::env::set_var("PAPYRUS_DEVICE_NAME", "First Mac");
        let returned = ProtectedLibrary::prepare_from_environment(&cache_one, &support_one)
            .unwrap()
            .unwrap();
        assert!(returned.status().read_only);
        assert_eq!(returned.status().writer_device, "Second Mac");
        assert_eq!(returned.status().lease_epoch, 2);
        drop(returned);
        std::env::set_var("PAPYRUS_DEVICE_NAME", "Second Mac");

        let before_invalid = second.status();
        let invalid = cache_two.join("nested");
        fs::create_dir_all(&invalid).unwrap();
        assert!(second.migrate_to_folder(&invalid).is_err());
        assert_eq!(
            second.status().display_location,
            before_invalid.display_location
        );
        assert_eq!(second.status().generation, before_invalid.generation);

        let chosen = root.path().join("chosen");
        fs::create_dir_all(&chosen).unwrap();
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &chosen);
        let custom = second.migrate_to_folder(&chosen).unwrap();
        assert_eq!(custom.backend, "Chosen folder");
        assert_eq!(custom.writer_device, "Second Mac");
        assert_eq!(custom.lease_epoch, 2);
        assert!(!custom.read_only);
        let authority: Authority = read_json(&support_two.join(AUTHORITY_FILE)).unwrap();
        assert_eq!(authority.location_kind, "custom");
        assert_eq!(
            authority.package,
            chosen
                .join(".Papyrus Library.papyruslibrary")
                .canonicalize()
                .unwrap()
        );

        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
        std::env::remove_var("PAPYRUS_DEVICE_NAME");
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_527_takeover_advances_epoch_and_stale_writer_cannot_publish() {
        // CONFORMANCE: REQ-PAP-294 / UT-PAP-527
        // COUNTEREXAMPLE: both Macs publish epoch 1 or stale work replaces the taken-over head.
        let _environment = environment();
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("iCloud/.Papyrus Library.papyruslibrary");
        let support_one = root.path().join("first");
        let cache_one = support_one.join("data");
        fs::create_dir_all(&cache_one).unwrap();
        fs::write(cache_one.join("document.html"), b"first").unwrap();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        std::env::set_var("PAPYRUS_DEVICE_NAME", "First Mac");
        let first = ProtectedLibrary::prepare_from_environment(&cache_one, &support_one)
            .unwrap()
            .unwrap();

        let support_two = root.path().join("second");
        let cache_two = support_two.join("data");
        std::env::set_var("PAPYRUS_DEVICE_NAME", "Second Mac");
        let second = ProtectedLibrary::prepare_from_environment(&cache_two, &support_two)
            .unwrap()
            .unwrap();
        assert!(second.status().read_only);
        assert_eq!(second.status().writer_device, "First Mac");
        let taken = second.take_over().unwrap();
        assert!(!taken.read_only);
        assert_eq!(taken.lease_epoch, 2);
        assert_eq!(taken.writer_device, "Second Mac");

        crate::library_fs::write(cache_one.join("document.html"), b"stale").unwrap();
        let error = first.commit().unwrap_err();
        assert!(error.contains("Second Mac owns"), "{error}");
        assert_eq!(fs::read(cache_one.join("document.html")).unwrap(), b"first");
        std::env::remove_var("PAPYRUS_DEVICE_NAME");
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_528_custom_location_rejects_nesting_and_switches_after_verification() {
        // CONFORMANCE: REQ-PAP-295 / UT-PAP-528
        // COUNTEREXAMPLE: a nested destination recurses, a custom folder is
        // still presented as iCloud, or Settings changes authority before
        // verification.
        let _environment = environment();
        let (root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        let nested = cache.join("nested");
        fs::create_dir_all(&nested).unwrap();
        assert!(library
            .migrate_to_folder(&nested)
            .unwrap_err()
            .contains("cannot contain"));
        let destination = root.path().join("chosen");
        fs::create_dir_all(&destination).unwrap();
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &destination);
        let status = library.migrate_to_folder(&destination).unwrap();
        assert_eq!(status.backend, "Chosen folder");
        assert_eq!(
            Path::new(&status.display_location).canonicalize().unwrap(),
            destination
                .join(".Papyrus Library.papyruslibrary")
                .canonicalize()
                .unwrap()
        );
        assert_eq!(
            verified_head(
                Path::new(&status.display_location),
                Some(&status.library_id),
                None
            )
            .unwrap()
            .generation,
            status.generation
        );
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    }

    #[test]
    fn ut_pap_528_local_handle_initializes_protection_and_enrolls_next_mutation() {
        // CONFORMANCE: REQ-PAP-295 / UT-PAP-528
        // COUNTEREXAMPLE: local status hides its live path, first migration
        // remains detached from the shared handle, or the next save changes
        // cache bytes without publishing a protected child generation, or a
        // later iCloud discovery overrides the folder the user chose, the
        // visible notice is absent, or returning local loses the selected
        // generation or leaves the former managed package behind.
        let _environment = environment();
        let (root, support, cache, _package) = fixture();
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        let handle = ProtectedLibraryHandle::new(&cache, &support, None);
        let local = handle.status();
        assert_eq!(local.backend, "Local library");
        assert_eq!(
            local.display_location,
            cache.canonicalize().unwrap().display().to_string()
        );
        assert_eq!(local.library_id, "");
        assert_eq!(local.generation, "");
        assert_eq!(local.last_verified_unix_ms, 0);
        assert_eq!(local.state, "local");
        assert_eq!(local.repaired_entries, 0);
        assert_eq!(local.quarantined_entries, 0);
        assert_eq!(local.writer_device, "");
        assert_eq!(local.lease_epoch, 0);
        assert!(!local.read_only);
        assert_eq!(local.error, None);
        assert_eq!(handle.reveal_path().unwrap(), cache.canonicalize().unwrap());

        let destination = root.path().join("chosen-local");
        fs::create_dir_all(&destination).unwrap();
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &destination);
        let protected = handle.migrate_to_folder(&destination).unwrap();
        assert_eq!(protected.backend, "Chosen folder");
        assert_eq!(protected.state, "protected");
        assert!(!protected.generation.is_empty());
        let first_generation = protected.generation.clone();
        let active = handle.active().unwrap().unwrap();
        let mut protected_snapshot = protected.clone();
        protected_snapshot.move_progress = None;
        assert_eq!(active.status(), protected_snapshot);
        assert_eq!(
            protected.move_progress.as_ref().unwrap().percentage,
            Some(100)
        );
        let notice = destination.join("Papyrus Library - Read Me.txt");
        let notice_text = fs::read_to_string(&notice).unwrap();
        assert!(notice_text.contains("Your Papyrus library is stored in this folder."));
        assert!(notice_text.contains("Storage and recovery"));
        let recovery_root = support.join("Library Recovery");
        if recovery_root.exists() {
            assert!(fs::read_dir(&recovery_root).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(&protected.library_id)
            }));
        }

        crate::library_fs::write(
            cache.join("after-initialization.txt"),
            b"protected next mutation",
        )
        .unwrap();
        active.commit().unwrap();
        let after = handle.status();
        assert_ne!(after.generation, first_generation);
        let manifest = verified_head(
            Path::new(&after.display_location),
            Some(&after.library_id),
            None,
        )
        .unwrap();
        assert!(
            manifest_entries(Path::new(&after.display_location), &manifest, Some(&cache))
                .unwrap()
                .iter()
                .any(|entry| {
                    entry.path == "after-initialization.txt"
                        && entry.length == b"protected next mutation".len() as u64
                })
        );

        let unrelated_icloud = root
            .path()
            .join("another-icloud-container")
            .join(".Papyrus Library.papyruslibrary");
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &unrelated_icloud);
        let relaunched = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();
        assert_eq!(relaunched.status().backend, "Chosen folder");
        assert_eq!(relaunched.status().generation, after.generation);
        assert_eq!(
            relaunched.package_path().unwrap().canonicalize().unwrap(),
            destination
                .join(".Papyrus Library.papyruslibrary")
                .canonicalize()
                .unwrap()
        );

        let selected_package = destination.join(".Papyrus Library.papyruslibrary");
        drop(relaunched);
        let local = handle.return_to_local().unwrap();
        assert_eq!(local.backend, "Local library");
        assert_eq!(
            local.display_location,
            cache.canonicalize().unwrap().display().to_string()
        );
        assert_eq!(local.library_id, "");
        assert_eq!(local.generation, "");
        assert_eq!(local.last_verified_unix_ms, 0);
        assert_eq!(local.state, "local");
        assert_eq!(local.repaired_entries, 0);
        assert_eq!(local.quarantined_entries, 0);
        assert_eq!(local.writer_device, "");
        assert_eq!(local.lease_epoch, 0);
        assert!(!local.read_only);
        assert_eq!(local.error, None);
        assert!(handle.active().unwrap().is_none());
        assert!(!support.join(AUTHORITY_FILE).exists());
        assert!(!selected_package.exists());
        assert!(!notice.exists());
        fs::write(cache.join("local-only.txt"), b"local after return").unwrap();

        std::env::set_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY", "0");
        let local_relaunch = ProtectedLibrary::prepare_from_environment(&cache, &support).unwrap();
        assert!(local_relaunch.is_none());
        assert_eq!(
            fs::read(cache.join("after-initialization.txt")).unwrap(),
            b"protected next mutation"
        );
        assert_eq!(
            fs::read(cache.join("local-only.txt")).unwrap(),
            b"local after return"
        );
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
        std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
    }

    #[test]
    fn ut_pap_528_development_support_package_is_a_managed_destination() {
        // CONFORMANCE: REQ-PAP-290 / UT-PAP-528
        // COUNTEREXAMPLE: Use iCloud rejects the development package name,
        // rewrites it onto the shipping package, or move-back deletes the
        // shipping package or the notice that package still shares.
        let _environment = environment();
        let previous_support = std::env::var_os("PAPYRUS_SUPPORT_DIRECTORY");
        let restore = || match &previous_support {
            Some(value) => std::env::set_var("PAPYRUS_SUPPORT_DIRECTORY", value),
            None => std::env::remove_var("PAPYRUS_SUPPORT_DIRECTORY"),
        };
        let support_name = "Papyrus-Dev-example";
        let development_name = format!(".Papyrus Library {support_name}.papyruslibrary");
        std::env::set_var("PAPYRUS_SUPPORT_DIRECTORY", support_name);

        let relative = PathBuf::from(&development_name);
        let rejected = validate_absolute_package(&relative).unwrap_err();
        assert!(rejected.contains("managed package name"), "{rejected}");
        let dotted = PathBuf::from(format!("/tmp/library/../{development_name}"));
        let unnormalized = validate_absolute_package(&dotted).unwrap_err();
        assert!(unnormalized.contains("not normalized"), "{unnormalized}");
        let other = PathBuf::from("/tmp/Documents/.Papyrus Library Other.papyruslibrary");
        let wrong_support = validate_absolute_package(&other).unwrap_err();
        assert!(
            wrong_support.contains("managed package name"),
            "{wrong_support}"
        );

        std::env::remove_var("PAPYRUS_SUPPORT_DIRECTORY");
        let shaped = PathBuf::from(format!("/tmp/Documents/{development_name}"));
        let absent_support = validate_absolute_package(&shaped).unwrap_err();
        assert!(
            absent_support.contains("managed package name"),
            "{absent_support}"
        );
        std::env::set_var("PAPYRUS_SUPPORT_DIRECTORY", "Papyrus");
        let production_support = validate_absolute_package(&shaped).unwrap_err();
        assert!(
            production_support.contains("managed package name"),
            "{production_support}"
        );
        std::env::set_var("PAPYRUS_SUPPORT_DIRECTORY", support_name);
        let accepted = validate_absolute_package(&shaped).unwrap();
        assert_eq!(accepted, shaped);
        assert!(validate_absolute_package(&PathBuf::from(
            "/tmp/Documents/.Papyrus Library.papyruslibrary"
        ))
        .is_ok());

        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", "/usr/bin/true");
        assert!(cloud_path(&shaped.join("HEAD")));
        assert!(cloud_path(Path::new(
            "/tmp/Documents/.Papyrus Library.papyruslibrary/HEAD"
        )));
        assert!(cloud_path(Path::new(
            "/tmp/Documents/Papyrus Library.papyruslibrary/HEAD"
        )));
        assert!(!cloud_path(&other.join("HEAD")));
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
        assert!(!cloud_path(&shaped.join("HEAD")));

        let (root, support, cache, _package) = fixture();
        let documents = root.path().join("Documents");
        fs::create_dir_all(&documents).unwrap();
        let shipping = documents.join(PACKAGE_NAME);
        fs::create_dir_all(&shipping).unwrap();
        fs::write(shipping.join("sentinel.txt"), b"shipping-library").unwrap();
        fs::write(documents.join(NOTICE_NAME), NOTICE_CONTENT).unwrap();
        let development = documents.join(&development_name);
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path());
        let preserved = validate_destination_package(&development, &cache, &support, None).unwrap();
        assert_eq!(
            preserved.file_name().and_then(|name| name.to_str()),
            Some(development_name.as_str())
        );
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &development);
        let handle = ProtectedLibraryHandle::new(&cache, &support, None);
        let selected = handle.migrate_to_icloud().unwrap();
        assert_eq!(selected.backend, "Papyrus iCloud");
        assert_eq!(
            PathBuf::from(&selected.display_location),
            development.canonicalize().unwrap()
        );
        assert!(development.join("HEAD").is_file());
        assert_eq!(
            fs::read(shipping.join("sentinel.txt")).unwrap(),
            b"shipping-library"
        );
        assert!(!shipping.join("HEAD").exists());
        assert_eq!(
            fs::read_to_string(documents.join(NOTICE_NAME)).unwrap(),
            NOTICE_CONTENT
        );

        let local = handle.return_to_local().unwrap();
        assert_eq!(local.state, "local");
        assert!(!development.exists());
        assert_eq!(
            fs::read(shipping.join("sentinel.txt")).unwrap(),
            b"shipping-library"
        );
        assert_eq!(
            fs::read_to_string(documents.join(NOTICE_NAME)).unwrap(),
            NOTICE_CONTENT
        );

        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
        restore();
    }

    #[test]
    fn ut_pap_528_managed_icloud_is_explicit_and_does_not_open_folder_choice() {
        // CONFORMANCE: REQ-PAP-290, REQ-PAP-295 / UT-PAP-528
        // COUNTEREXAMPLE: discovering the app-specific container moves a local
        // library, Use iCloud ignores that exact candidate, or an absent
        // candidate silently falls back to an arbitrary folder.
        let _environment = environment();
        let (root, support, cache, _package) = fixture();
        let candidate = root
            .path()
            .join("managed-icloud/Documents/.Papyrus Library.papyruslibrary");
        fs::create_dir_all(candidate.parent().unwrap()).unwrap();
        std::env::set_var(
            "PAPYRUS_TEST_STORAGE_ROOT",
            root.path().join("managed-icloud"),
        );
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &candidate);
        let handle = ProtectedLibraryHandle::new(&cache, &support, None);
        assert_eq!(handle.status().state, "local");

        let selected = handle.migrate_to_icloud().unwrap();
        assert_eq!(selected.backend, "Papyrus iCloud");
        assert_eq!(
            PathBuf::from(&selected.display_location),
            candidate.canonicalize().unwrap()
        );
        assert!(candidate.exists());
        assert!(candidate
            .parent()
            .unwrap()
            .join("Papyrus Library - Read Me.txt")
            .is_file());

        let (other_root, other_support, other_cache, _other_package) = fixture();
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        let unavailable = ProtectedLibraryHandle::new(&other_cache, &other_support, None)
            .migrate_to_icloud()
            .unwrap_err();
        assert!(
            unavailable.contains("iCloud is unavailable"),
            "{unavailable}"
        );
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
        drop(other_root);
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_528_cleanup_failure_reports_new_authority_without_rollback() {
        // CONFORMANCE: REQ-PAP-295 / UT-PAP-528
        // COUNTEREXAMPLE: failure to remove the retired package rolls authority
        // back, deletes the completed destination, or returns the former
        // location without the specific cleanup warning.
        use std::os::unix::fs::PermissionsExt;

        let _environment = environment();
        let (root, support, cache, _package) = fixture();
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path());
        let handle = ProtectedLibraryHandle::new(&cache, &support, None);
        let former = root.path().join("former");
        let selected = root.path().join("selected");
        fs::create_dir_all(&former).unwrap();
        fs::create_dir_all(&selected).unwrap();
        handle.migrate_to_folder(&former).unwrap();
        fs::set_permissions(&former, fs::Permissions::from_mode(0o500)).unwrap();

        let status = handle.migrate_to_folder(&selected).unwrap();
        assert_eq!(status.backend, "Chosen folder");
        assert_eq!(
            PathBuf::from(&status.display_location),
            selected.canonicalize().unwrap().join(PACKAGE_NAME)
        );
        assert!(status.error.as_deref().is_some_and(|error| error
            .contains("the library moved, but its former package could not be removed")));
        assert_eq!(handle.status().display_location, status.display_location);
        assert!(selected.join(PACKAGE_NAME).join("HEAD").is_file());

        fs::set_permissions(&former, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    }

    #[test]
    fn ut_pap_528_return_to_local_rejects_an_unverified_head_without_clearing_authority() {
        // CONFORMANCE: REQ-PAP-295 / UT-PAP-528
        // COUNTEREXAMPLE: a damaged selected package is accepted as local or
        // failure clears the authority and strands the only authenticated copy.
        let _environment = environment();
        let (root, support, cache, _package) = fixture();
        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
        let handle = ProtectedLibraryHandle::new(&cache, &support, None);
        let destination = root.path().join("chosen-return-failure");
        fs::create_dir_all(&destination).unwrap();
        std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &destination);
        let protected = handle.migrate_to_folder(&destination).unwrap();
        let package = PathBuf::from(&protected.display_location);
        let valid_head = fs::read(package.join("HEAD")).unwrap();
        fs::write(package.join("HEAD"), b"not authenticated json").unwrap();

        let error = handle.return_to_local().unwrap_err();
        assert!(
            error.contains("cannot read protected library head"),
            "{error}"
        );
        assert!(handle.active().unwrap().is_some());
        assert!(support.join(AUTHORITY_FILE).exists());
        assert!(package.exists());

        fs::write(package.join("HEAD"), &valid_head).unwrap();
        std::env::set_var("PAPYRUS_TEST_AUTHORITY_REMOVE_FAIL", "1");
        let removal_error = handle.return_to_local().unwrap_err();
        assert!(
            removal_error.contains("protected authority was restored"),
            "{removal_error}"
        );
        assert!(handle.active().unwrap().is_some());
        assert!(support.join(AUTHORITY_FILE).exists());
        assert_eq!(fs::read(package.join("HEAD")).unwrap(), valid_head);

        std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
        std::env::remove_var("PAPYRUS_TEST_AUTHORITY_REMOVE_FAIL");
    }

    #[test]
    fn ut_pap_528_rejects_unsafe_destination_classes_before_writing() {
        // CONFORMANCE: REQ-PAP-295 / UT-PAP-528
        // COUNTEREXAMPLE: Settings accepts a temporary, cache, system, app
        // bundle, or unsupported network destination and starts copying data.
        let _environment = environment();
        let (root, support, cache, package) = fixture();
        std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
        let library = ProtectedLibrary::prepare_from_environment(&cache, &support)
            .unwrap()
            .unwrap();

        for relative in ["temporary", "Caches", "Other.app/Contents"] {
            let destination = root.path().join(relative);
            fs::create_dir_all(&destination).unwrap();
            let before = library.status();
            let error = library.migrate_to_folder(&destination).unwrap_err();
            assert!(
                error.contains("not a safe durable library location"),
                "{relative}: {error}"
            );
            let after = library.status();
            assert_eq!(after.display_location, before.display_location);
            assert_eq!(after.generation, before.generation);
            assert!(!destination.join(".Papyrus Library.papyruslibrary").exists());
        }

        std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    }

    #[test]
    fn ut_pap_1147_vault_exclusion_and_shield_preservation() {
        // CONFORMANCE: REQ-PAP-445 / UT-PAP-1147
        // COUNTEREXAMPLE: excluded_entry allows device-local model/source/speech
        // settings into a Vault snapshot or excludes desktop Privacy Shield
        // metadata from Vault sync.
        for excluded_rel in [
            "selection.json",
            ".local-model-selection.json",
            "sources.json",
            "source-access.json",
            "source-symlink-consents.json",
            "speech-downloads.json",
            "identities/profiles/fp-1/selection.json",
            "identities/profiles/fp-1/sources.json",
            "identities/profiles/fp-1/speech-downloads/en-us.bin",
            "models/local.gguf",
        ] {
            assert!(
                excluded_entry(Path::new(excluded_rel)),
                "device-local path must be excluded from Vault: {excluded_rel}"
            );
        }

        for included_rel in [
            "documents/doc-1/meta.json",
            "documents/doc-1/content.html",
            "privacy-shield/choices.json",
            "privacy-shield/tables/default.json",
            "identities/profiles/fp-1/privacy-shield/choices.json",
            "tools.json",
            "ui-preferences.json",
            "profile.json",
        ] {
            assert!(
                !excluded_entry(Path::new(included_rel)),
                "portable and Privacy Shield metadata must stay included in Vault: {included_rel}"
            );
        }
    }

    #[test]
    fn ut_pap_523_rejects_invalid_package_ids_digests_and_predictable_temp_cache() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-523
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-523
        // COUNTEREXAMPLE: verified_head, verified_generation, discovery::shallow_head,
        // discovery::discover, or IndexStore accepts ../, /abs, uppercase/non-hex IDs or digests,
        // or manifest_entries_with_directories/verified_generation_with_cache creates a predictable
        // papyrus-index-<library_id> directory in std::env::temp_dir().
        let _environment = environment();
        let (root, support, cache, package) = fixture();
        drop(
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "icloud")
                .unwrap(),
        );
        let authority: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
        let valid_manifest = authority.cached_manifest.clone().unwrap();
        let valid_lib = valid_manifest.library_id.clone();
        let valid_gen = valid_manifest.generation.clone();
        let signing_key = library_signing_key(&support).unwrap();

        // 1. Place a valid signed manifest OUTSIDE package/generations at package/../outside.json.
        let escaped_manifest = Manifest {
            library_id: valid_lib.clone(),
            generation: "../../outside".into(),
            ..valid_manifest.clone()
        };
        let mut outside = escaped_manifest.clone();
        outside.signature = URL_SAFE_NO_PAD.encode(
            signing_key
                .sign(&unsigned_manifest(&outside).unwrap())
                .to_bytes(),
        );
        write_json_atomic(&package.parent().unwrap().join("outside.json"), &outside).unwrap();

        // Crafted HEAD cases must all fail in verified_head, shallow_head, and discover.
        for (bad_lib, bad_gen) in [
            ("../escaped".to_string(), valid_gen.clone()),
            ("/tmp/abslib".to_string(), valid_gen.clone()),
            ("A".repeat(32), valid_gen.clone()),
            ("".to_string(), valid_gen.clone()),
            ("-leading".to_string(), valid_gen.clone()),
            ("bad.dot".to_string(), valid_gen.clone()),
            ("a".repeat(65), valid_gen.clone()),
            (valid_lib.clone(), "../../outside".to_string()),
            (valid_lib.clone(), "/tmp/absgen".to_string()),
            (valid_lib.clone(), "B".repeat(32)),
            (valid_lib.clone(), "short".to_string()),
        ] {
            let bad_head = Head {
                schema: INDEX_SCHEMA,
                library_id: bad_lib.clone(),
                generation: bad_gen.clone(),
                lease: valid_manifest.lease.clone(),
            };
            fs::write(
                package.join("HEAD"),
                serde_json::to_vec_pretty(&bad_head).unwrap(),
            )
            .unwrap();
            assert!(
                verified_head(&package, None, None).is_err(),
                "verified_head must reject ({bad_lib}, {bad_gen})"
            );
            assert!(
                discovery::shallow_head(&package).is_err(),
                "shallow_head must reject ({bad_lib}, {bad_gen})"
            );
            assert!(
                matches!(
                    discovery::discover(&package, &cache, &support),
                    discovery::Discovery::Failed(_)
                ),
                "discover must fail on ({bad_lib}, {bad_gen})"
            );
        }

        // Restore valid HEAD, then verify verified_generation & IndexStore reject invalid IDs/digests.
        publish_head(
            &package,
            &Head {
                schema: INDEX_SCHEMA,
                library_id: valid_lib.clone(),
                generation: valid_gen.clone(),
                lease: valid_manifest.lease.clone(),
            },
        )
        .unwrap();
        assert!(verified_generation(&package, &valid_lib, "../../outside", None).is_err());
        assert!(verified_generation(&package, "../bad", &valid_gen, None).is_err());

        let temp_store_dir = root.path().join("idx-cache");
        let mut idx_store = index_store::IndexStore::new(&package, &temp_store_dir).unwrap();
        use path_index::NodeStore;
        assert!(idx_store.load("../escape").is_err());
        assert!(idx_store.save("not-a-64-hex-digest", b"bad").is_err());
        assert!(!temp_store_dir.join("not-a-64-hex-digest").exists());

        // Manifest with invalid index_root / parent / entry.sha256 must also fail validation.
        let mut bad_root_manifest = valid_manifest.clone();
        bad_root_manifest.index_root = Some("../badroot".into());
        bad_root_manifest.signature = URL_SAFE_NO_PAD.encode(
            signing_key
                .sign(&unsigned_manifest(&bad_root_manifest).unwrap())
                .to_bytes(),
        );
        let bad_gen_id = "f".repeat(32);
        bad_root_manifest.generation = bad_gen_id.clone();
        bad_root_manifest.signature = URL_SAFE_NO_PAD.encode(
            signing_key
                .sign(&unsigned_manifest(&bad_root_manifest).unwrap())
                .to_bytes(),
        );
        write_json_atomic(
            &package
                .join("generations")
                .join(format!("{bad_gen_id}.json")),
            &bad_root_manifest,
        )
        .unwrap();
        assert!(verified_generation(&package, &valid_lib, &bad_gen_id, None).is_err());

        // 2. Ephemeral index checks with cache = None must never create predictable std::env::temp_dir()/papyrus-index-<id>.
        let predictable = std::env::temp_dir().join(format!("papyrus-index-{valid_lib}"));
        let _ = fs::remove_dir_all(&predictable);
        assert!(!predictable.exists());
        let entries = manifest_entries_with_directories(&package, &valid_manifest, None).unwrap();
        assert!(!entries.is_empty());
        assert!(
            !predictable.exists(),
            "manifest_entries_with_directories must not create predictable temp dir {}",
            predictable.display()
        );
        let verified =
            verified_generation_with_cache(&package, &valid_lib, &valid_gen, None, None).unwrap();
        assert_eq!(verified.generation, valid_gen);
        assert!(
            !predictable.exists(),
            "verified_generation_with_cache must not create predictable temp dir {}",
            predictable.display()
        );
    }

    #[test]
    fn ut_pap_886_storage_coordinator_override_requires_sibling_or_test_permission() {
        // CONFORMANCE: REQ-PAP-064 / UT-PAP-528
        // COUNTEREXAMPLE: an unguarded release binary executes an arbitrary
        // executable named by ambient PAPYRUS_STORAGE_COORDINATOR.
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("PapyrusServer");
        let sibling = dir.path().join(if cfg!(windows) {
            "PapyrusStorageCoordinator.exe"
        } else {
            "PapyrusStorageCoordinator"
        });
        let decoy = dir.path().join("decoy-coordinator");
        fs::write(&exe, b"").unwrap();
        fs::write(&sibling, b"").unwrap();
        fs::write(&decoy, b"").unwrap();

        assert_eq!(
            resolve_storage_coordinator_with(false, Some(decoy.as_os_str()), Some(&exe)),
            None
        );
        assert_eq!(
            resolve_storage_coordinator_with(false, Some(sibling.as_os_str()), Some(&exe)),
            Some(sibling.clone())
        );
        assert_eq!(
            resolve_storage_coordinator_with(true, Some(decoy.as_os_str()), Some(&exe)),
            Some(decoy)
        );
    }

    #[test]
    fn ut_pap_628_coordinator_transient_retry_and_permanent_refusal() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a transient post-wake File Provider claim fails
        // immediately with HTTP 507, or retry repeats destinationExists, usage,
        // integrity, timeout, or write operations.
        assert!(is_retryable_coordinator_failure(
            "read",
            Some(1),
            "NSFileCoordinator temporarily unavailable"
        ));
        assert!(is_retryable_coordinator_failure("batch", Some(1), "busy"));
        assert!(is_retryable_coordinator_failure("verify", Some(1), ""));
        assert!(is_retryable_coordinator_failure("status", Some(1), ""));
        assert!(!is_retryable_coordinator_failure("write", Some(1), "busy"));
        assert!(!is_retryable_coordinator_failure("create", Some(1), "busy"));
        assert!(!is_retryable_coordinator_failure("prune", Some(1), "busy"));
        assert!(!is_retryable_coordinator_failure("read", Some(2), "usage"));
        assert!(!is_retryable_coordinator_failure(
            "read",
            Some(3),
            "destination exists"
        ));
        assert!(!is_retryable_coordinator_failure("read", None, "killed"));
        for msg in [
            "integrity mismatch",
            "digest mismatch",
            "No such file or directory",
            "The file doesn't exist.",
            "corrupt manifest",
            "refused by policy",
        ] {
            assert!(
                !is_retryable_coordinator_failure("read", Some(1), msg),
                "must not retry permanent stderr: {msg}"
            );
        }

        let _environment = tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("flaky-coordinator");
        let counter = dir.path().join("count");
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        fs::write(&src, b"hello").unwrap();
        fs::write(
            &helper,
            format!(
                r#"#!/usr/bin/env python3
import os, sys, shutil
counter = {:?}
mode = os.environ.get('COORD_MODE', 'transient_then_ok')
n = 0
if os.path.exists(counter):
    n = int(open(counter).read().strip() or '0')
n += 1
open(counter, 'w').write(str(n))
if mode == 'transient_then_ok':
    if n < 3:
        sys.stderr.write('temporary FileProvider interruption\n')
        sys.exit(1)
    shutil.copyfile(sys.argv[2], sys.argv[3])
    sys.exit(0)
if mode == 'exit3':
    sys.stderr.write('destination already exists\n')
    sys.exit(3)
if mode == 'exit2':
    sys.stderr.write('usage error\n')
    sys.exit(2)
if mode == 'missing':
    sys.stderr.write('No such file or directory\n')
    sys.exit(1)
if mode == 'integrity':
    sys.stderr.write('integrity check failed\n')
    sys.exit(1)
if mode == 'write_fail':
    sys.stderr.write('temporary error\n')
    sys.exit(1)
"#,
                counter.to_str().unwrap()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", &helper);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // 1. Two transient failures followed by success on attempt 3.
            let _ = fs::remove_file(&counter);
            std::env::set_var("COORD_MODE", "transient_then_ok");
            coordinated_transfer("read", &src, &dst).expect("retries transient read");
            assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "3");
            assert_eq!(fs::read(&dst).unwrap(), b"hello");

            // 2. Permanent failures and writes execute exactly once.
            for (op, mode) in [
                ("read", "exit3"),
                ("read", "exit2"),
                ("read", "missing"),
                ("read", "integrity"),
                ("write", "write_fail"),
            ] {
                let _ = fs::remove_file(&counter);
                std::env::set_var("COORD_MODE", mode);
                assert!(
                    coordinated_transfer(op, &src, &dst).is_err(),
                    "{op}/{mode} must fail"
                );
                assert_eq!(
                    fs::read_to_string(&counter).unwrap().trim(),
                    "1",
                    "{op}/{mode} must not retry"
                );
            }
        }));
        std::env::remove_var("COORD_MODE");
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
        outcome.unwrap();
    }
}
