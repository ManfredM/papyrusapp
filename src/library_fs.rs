//! DET-PAP-341: enroll library writes before changing durable bytes.
//! Outside registered library roots these functions preserve std::fs behavior.

#[path = "library_fs_events.rs"]
mod events;

use sha2::{Digest, Sha256};
pub use std::fs::{
    canonicalize, metadata, read_dir, read_link, set_permissions, symlink_metadata, DirEntry,
    Metadata, Permissions, ReadDir, TryLockError,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock, Weak},
};

type PublisherBinding = (
    Weak<crate::protected_library::ProtectedLibrary>,
    Arc<tokio::sync::Mutex<()>>,
);
type ActivePublisher = (
    Arc<crate::protected_library::ProtectedLibrary>,
    Arc<tokio::sync::Mutex<()>>,
);
type ReadSnapshot = Arc<Mutex<io::Cursor<Vec<u8>>>>;

pub(crate) trait ReadAuthority: Send + Sync {
    fn ensure_write(&self) -> io::Result<()>;
    fn exists(&self, relative: &Path) -> io::Result<bool>;
    fn read(&self, relative: &Path, bytes: io::Result<Vec<u8>>) -> io::Result<Vec<u8>>;
    fn reconcile(&self, relative: &Path, local: &Path) -> io::Result<bool> {
        match self.read(relative, fs::read(local)) {
            Ok(_) => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
}

pub(crate) const INTEGRITY_COLLISION_REFUSAL: &str =
    "an external change interrupted a pending library mutation; Papyrus is repairing the last verified state";
// REQ-PAP-346 / DET-PAP-341: the immediately preceding release persisted
// this exact recoverable collision marker. Keep the compatibility finite and
// exact; unrelated historical refusal text must still require explicit audit.
const PREDECESSOR_INTEGRITY_COLLISION_REFUSAL: &str =
    "an external change interrupted a pending library mutation; open Storage and recovery and Retry";
#[cfg(test)]
type AuditEvent = (PathBuf, Option<Vec<u8>>);
#[cfg(test)]
thread_local! {static AUDIT_EVENTS: std::cell::RefCell<Vec<AuditEvent>> = const { std::cell::RefCell::new(Vec::new()) };}
/// Issue #1700 (UT-PAP-1090): the next audit barrier on this thread also
/// reports `path`, as FSEvents does when it delivers a self-generated event
/// despite IgnoreSelf. With `bytes`, they are written first, as an outside
/// change that arrived during the audit.
#[cfg(test)]
pub(crate) fn inject_audit_event(path: &Path, bytes: Option<&[u8]>) {
    AUDIT_EVENTS.with(|events| {
        events
            .borrow_mut()
            .push((path.to_path_buf(), bytes.map(<[u8]>::to_vec)))
    });
}
/// UT-PAP-808: hold the native watcher of `root` after its history replay.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn hold_watcher_start(root: &Path, hold: std::time::Duration) {
    events::hold_start(root, Some(hold));
}
/// UT-PAP-824: end the native watcher of `root` once without reporting ready.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn fail_watcher_start(root: &Path) {
    events::hold_start(root, None);
}
pub(crate) const NATIVE_EVENT_HISTORY_REFUSAL: &str =
    "native library change history is incomplete; run Verify now before saving";
/// Exported watcher stop/timeout refusals (issue #2459, REQ-PAP-346): treated
/// as self-auditable so `verify_and_repair()` opens a fresh native watcher
/// instead of permanently latching read-only after hibernation.
pub(crate) const NATIVE_WATCH_STOPPED_REFUSAL: &str = events::STOPPED;
pub(crate) const NATIVE_WATCH_TIMEOUT_REFUSAL: &str = events::TIMED_OUT;
/// UT-PAP-628 (issue #2459): inject a single `Watch::drain` failure on this
/// thread to test post-hibernation timeout/stop self-heal deterministically.
#[cfg(test)]
pub(crate) fn inject_watch_drain_error(message: &str) {
    events::inject_drain_error(message);
}
/// Latched by `begin_audit` and removed by `finish_audit`; found at open, it
/// proves a verification that never finished (issue #1575, DET-PAP-341).
pub(crate) const AUDIT_INCOMPLETE_REFUSAL: &str =
    "library verification has not completed; run Verify now before saving";

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExpectedState {
    Missing,
    Directory,
    File { length: u64, sha256: [u8; 32] },
}

#[derive(Default)]
struct Pending {
    sequence: u64,
    paths: BTreeMap<PathBuf, u64>,
    trusted: BTreeSet<PathBuf>,
    expected: BTreeMap<PathBuf, ExpectedState>,
    /// Paths opened through a writing handle: their bytes keep changing after
    /// the enrolling call, so every later mutation refreshes them too.
    writers: BTreeSet<PathBuf>,
}

pub(crate) struct Journal {
    root: PathBuf,
    supplied_root: PathBuf,
    file: PathBuf,
    pending: Mutex<Pending>,
    events: Mutex<events::Watch>,
    refusal: Mutex<Option<String>>,
    refusal_file: PathBuf,
    cursor: Mutex<u64>,
    cursor_file: PathBuf,
    io_gate: Mutex<()>,
    open_writers: std::sync::atomic::AtomicUsize,
    event_gate: Mutex<()>,
    authority: RwLock<Option<Arc<dyn ReadAuthority>>>,
    publisher: RwLock<Option<PublisherBinding>>,
}

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Journal")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

static ROOTS: OnceLock<Mutex<Vec<Weak<Journal>>>> = OnceLock::new();

// CONFORMANCE: REQ-PAP-346 / UT-PAP-628 / IT-PAP-202
// COUNTEREXAMPLE: fsync completes while macOS has not reported a fixture's
// outside paths or persisted them to its historical store; immediate recovery is
// then mistaken for lost native history or misses the outside change.
#[cfg(test)]
fn fixture_advance_progress(
    has_paths: bool,
    batch_cursor: u64,
    prior_cursor: &mut u64,
    now: std::time::Instant,
    last_progress: &mut std::time::Instant,
) -> bool {
    if has_paths || batch_cursor > *prior_cursor {
        *prior_cursor = (*prior_cursor).max(batch_cursor);
        *last_progress = now;
        true
    } else {
        false
    }
}

#[cfg(test)]
fn fixture_live_timed_out(
    marker_seen: bool,
    post_marker_deadline: Option<std::time::Instant>,
    now: std::time::Instant,
    last_progress: std::time::Instant,
    stall_window: std::time::Duration,
) -> bool {
    (marker_seen && post_marker_deadline.is_some_and(|deadline| now >= deadline))
        || (!marker_seen && now.duration_since(last_progress) >= stall_window)
}

#[cfg(all(test, target_os = "macos"))]
fn fixture_digest(path: &Path) -> Option<[u8; 32]> {
    fs::read(path)
        .ok()
        .map(|bytes| Sha256::digest(&bytes).into())
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) struct NativeExternalFixture {
    root: PathBuf,
    since: u64,
    watch: Option<events::Watch>,
    paths: BTreeSet<PathBuf>,
    before: BTreeMap<PathBuf, Option<[u8; 32]>>,
    marker: PathBuf,
}

#[cfg(all(test, target_os = "macos"))]
impl NativeExternalFixture {
    pub(crate) fn observe(paths: &[&Path]) -> io::Result<Self> {
        let mut required = BTreeSet::new();
        for path in paths {
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("external fixture has no parent"))?;
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("external fixture has no file name"))?;
            required.insert(fs::canonicalize(parent)?.join(name));
        }
        let mut root = required
            .first()
            .and_then(|path| path.parent())
            .ok_or_else(|| io::Error::other("external fixture has no changed paths"))?;
        while !required.iter().all(|path| path.starts_with(root)) {
            root = root
                .parent()
                .ok_or_else(|| io::Error::other("external fixture has no common root"))?;
        }
        let root = root.to_path_buf();
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        let marker = root.join(format!(
            ".papyrus-native-fixture-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        let watch = events::Watch::open(&root, None)?;
        let since = watch.initial_cursor;
        let baseline = watch.drain()?;
        if let Some(error) = baseline.error {
            return Err(io::Error::other(error));
        }
        let before = required
            .iter()
            .map(|path| (path.clone(), fixture_digest(path)))
            .collect();
        required.insert(marker.clone());
        Ok(Self {
            root,
            since,
            watch: Some(watch),
            paths: required,
            before,
            marker,
        })
    }

    pub(crate) fn marker(&self) -> &Path {
        &self.marker
    }

    pub(crate) fn settle(mut self) -> io::Result<()> {
        let started = std::time::Instant::now();
        let stall_window = std::time::Duration::from_secs(15);
        let drain_interval = std::time::Duration::from_secs(2);
        let hist_probe_delay = std::time::Duration::from_secs(5);
        let hist_probe_interval = std::time::Duration::from_secs(5);
        let post_marker_window = std::time::Duration::from_secs(5);
        let mut live_cursor = self.since;
        let mut hist_cursor = self.since;
        let mut remaining = self.paths.clone();
        let mut seq = 0u64;
        let mut last_seq = u64::MAX;
        let mut last_drain = started - drain_interval;
        let mut last_hist_probe = started + hist_probe_delay - hist_probe_interval;
        let mut last_progress = started;
        let mut post_marker_deadline: Option<std::time::Instant> = None;
        let live_cursor = loop {
            let tick = std::time::Instant::now();
            let should_drain = seq != last_seq || tick.duration_since(last_drain) >= drain_interval;
            if should_drain {
                last_seq = seq;
                last_drain = tick;
                let batch = self
                    .watch
                    .as_ref()
                    .ok_or_else(|| io::Error::other("native fixture watch missing"))?
                    .drain()?;
                if let Some(error) = batch.error {
                    return Err(io::Error::other(error));
                }
                let drained_at = std::time::Instant::now();
                fixture_advance_progress(
                    !batch.paths.is_empty(),
                    batch.cursor,
                    &mut live_cursor,
                    drained_at,
                    &mut last_progress,
                );
                for path in batch.paths.keys() {
                    remaining.remove(path);
                }
                if remaining.is_empty() {
                    break live_cursor;
                }
                let marker_seen = !remaining.contains(&self.marker);
                if marker_seen && post_marker_deadline.is_none() {
                    post_marker_deadline = Some(drained_at + post_marker_window);
                }
            }
            if remaining.contains(&self.marker)
                && tick.duration_since(started) >= hist_probe_delay
                && tick.duration_since(last_hist_probe) >= hist_probe_interval
            {
                last_hist_probe = tick;
                let replay = events::Watch::open(&self.root, Some(self.since))?;
                let hbatch = replay.drain()?;
                drop(replay);
                if let Some(error) = hbatch.error {
                    return Err(io::Error::other(error));
                }
                fixture_advance_progress(
                    !hbatch.paths.is_empty(),
                    hbatch.cursor,
                    &mut hist_cursor,
                    std::time::Instant::now(),
                    &mut last_progress,
                );
                // IgnoreSelf does not filter macOS historical replay events, so
                // accept only after both the marker and a changed digest relative
                // to the pre-observe snapshot appear on every requested path.
                if hbatch.cursor > self.since
                    && hbatch.paths.contains_key(&self.marker)
                    && self.before.iter().all(|(path, prior)| {
                        hbatch.paths.contains_key(path) && fixture_digest(path) != *prior
                    })
                {
                    drop(self.watch.take());
                    fs::remove_file(&self.marker)?;
                    return Ok(());
                }
                if hbatch.paths.contains_key(&self.marker) {
                    remaining.remove(&self.marker);
                    if post_marker_deadline.is_none() {
                        post_marker_deadline = Some(std::time::Instant::now() + post_marker_window);
                    }
                }
            }
            let check_now = std::time::Instant::now();
            let marker_seen = !remaining.contains(&self.marker);
            if fixture_live_timed_out(
                marker_seen,
                post_marker_deadline,
                check_now,
                last_progress,
                stall_window,
            ) {
                let os_cursor = events::current_event_id();
                return Err(io::Error::other(format!(
                    "native fixture changes were not acknowledged: {remaining:?} (live_cursor={live_cursor}, hist_cursor={hist_cursor}, os_cursor={os_cursor}, elapsed={:.2}s)",
                    check_now.duration_since(started).as_secs_f64()
                )));
            }
            let wait = if let Some(deadline) = post_marker_deadline {
                deadline
                    .saturating_duration_since(check_now)
                    .min(std::time::Duration::from_millis(200))
            } else {
                std::time::Duration::from_millis(200)
            };
            self.watch
                .as_ref()
                .ok_or_else(|| io::Error::other("native fixture watch missing"))?
                .wait_activity(&mut seq, wait);
        };
        drop(self.watch.take());
        // Wait for macOS fseventsd to persist the live-observed events into its
        // historical log so an immediate historical replay from a prior cursor
        // sees every foreign path and the advancing event ID.
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-628
        // COUNTEREXAMPLE: fixed wall-clock caps abort a healthy wait while the
        // watched stream is actively advancing, or unrelated volume-wide OS
        // activity keeps a stalled wait alive forever.
        let hist_started = std::time::Instant::now();
        let mut hist_last_progress = hist_started;
        let mut backoff = std::time::Duration::from_millis(50);
        loop {
            let replay = events::Watch::open(&self.root, Some(self.since))?;
            let batch = replay.drain()?;
            drop(replay);
            if let Some(error) = batch.error {
                return Err(io::Error::other(error));
            }
            if batch.cursor >= live_cursor
                && self.paths.iter().all(|path| batch.paths.contains_key(path))
            {
                fs::remove_file(&self.marker)?;
                return Ok(());
            }
            let now = std::time::Instant::now();
            fixture_advance_progress(
                false,
                batch.cursor,
                &mut hist_cursor,
                now,
                &mut hist_last_progress,
            );
            let idle = now.duration_since(hist_last_progress);
            if idle >= stall_window {
                let os_cursor = events::current_event_id();
                let missing: Vec<_> = self
                    .paths
                    .iter()
                    .filter(|path| !batch.paths.contains_key(*path))
                    .collect();
                return Err(io::Error::other(format!(
                    "native fixture historical replay stalled (hist_cursor={}, live_cursor={live_cursor}, os_cursor={os_cursor}, elapsed={:.2}s, missing={missing:?})",
                    batch.cursor,
                    now.duration_since(hist_started).as_secs_f64()
                )));
            }
            std::thread::park_timeout(backoff.min(stall_window.saturating_sub(idle)));
            backoff = (backoff * 2).min(std::time::Duration::from_millis(500));
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn current_event_cursor(root: &Path) -> io::Result<u64> {
    let watch = events::Watch::open(&fs::canonicalize(root)?, None)?;
    Ok(watch.initial_cursor)
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn replay_paths_since(root: &Path, since: u64) -> io::Result<BTreeSet<PathBuf>> {
    let watch = events::Watch::open(&fs::canonicalize(root)?, Some(since))?;
    let batch = watch.drain()?;
    if let Some(error) = batch.error {
        return Err(io::Error::other(error));
    }
    Ok(batch.paths.into_keys().collect())
}

#[cfg(all(test, target_os = "macos"))]
impl Drop for NativeExternalFixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.marker);
    }
}

impl Journal {
    #[cfg(test)]
    pub(crate) fn open(root: &Path, support: &Path) -> io::Result<Arc<Self>> {
        Self::open_reporting(root, support, &mut || {})
    }

    /// Like [`Journal::open`], calling `slow` once when replaying the change
    /// history since the saved cursor takes longer than a second (issue #1325).
    pub(crate) fn open_reporting(
        root: &Path,
        support: &Path,
        slow: &mut dyn FnMut(),
    ) -> io::Result<Arc<Self>> {
        let supplied_root = if root.is_absolute() {
            root.to_path_buf()
        } else {
            std::env::current_dir()?.join(root)
        };
        let root = absolute(root)?;
        fs::create_dir_all(support)?;
        let mut roots = ROOTS
            .get_or_init(Default::default)
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        roots.retain(|root| root.strong_count() > 0);
        if let Some(old) = roots
            .iter()
            .filter_map(Weak::upgrade)
            .find(|old| old.root == root)
        {
            return Ok(old);
        }
        let file = support.join(".papyrus-library-changes.jsonl");
        let cursor_file = support.join(".papyrus-library-event-cursor");
        let cursor = match fs::read_to_string(&cursor_file) {
            Ok(text) => Some(
                text.trim()
                    .parse::<u64>()
                    .map_err(|e| io::Error::other(e.to_string()))?,
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let refusal_file = support.join(".papyrus-library-event-refusal");
        let mut refusal = match fs::read_to_string(&refusal_file) {
            Ok(error) => Some(error),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let (events, reset_cursor) = match events::Watch::open_reporting(&root, cursor, slow) {
            Ok(events) => (events, false),
            Err(error) if cursor.is_some() && error.to_string() == NATIVE_EVENT_HISTORY_REFUSAL => {
                let events = events::Watch::open(&root, None)?;
                refusal = Some(NATIVE_EVENT_HISTORY_REFUSAL.into());
                fs::write(&refusal_file, NATIVE_EVENT_HISTORY_REFUSAL)?;
                crate::library_fs::sync_path_unwrapped(&refusal_file)?;
                crate::library_fs::sync_path_unwrapped(support)?;
                (events, true)
            }
            Err(error) => return Err(error),
        };
        if cursor.is_none() || reset_cursor {
            fs::write(&cursor_file, events.initial_cursor.to_string())?;
            crate::library_fs::sync_path_unwrapped(&cursor_file)?;
            crate::library_fs::sync_path_unwrapped(support)?;
        }
        let mut pending = Pending::default();
        match fs::read_to_string(&file) {
            Ok(text) => {
                for line in text.lines() {
                    let path: PathBuf = serde_json::from_str(line)
                        .map_err(|error| io::Error::other(error.to_string()))?;
                    validate_relative(&path)?;
                    pending.sequence += 1;
                    pending.paths.insert(path, pending.sequence);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let journal = Arc::new(Self {
            root,
            supplied_root,
            file,
            pending: Mutex::new(pending),
            cursor: Mutex::new(if reset_cursor {
                events.initial_cursor
            } else {
                cursor.unwrap_or(events.initial_cursor)
            }),
            cursor_file,
            events: Mutex::new(events),
            refusal: Mutex::new(refusal),
            refusal_file,
            io_gate: Mutex::new(()),
            open_writers: Default::default(),
            event_gate: Mutex::new(()),
            authority: RwLock::new(None),
            publisher: RwLock::new(None),
        });
        roots.push(Arc::downgrade(&journal));
        Ok(journal)
    }

    pub(crate) fn ensure_closed_writers(&self) -> io::Result<()> {
        if self.open_writers.load(std::sync::atomic::Ordering::Acquire) != 0 {
            return Err(io::Error::other(
                "library writer is still open; retry publication after the write finishes",
            ));
        }
        Ok(())
    }
    pub(crate) fn lock_io(&self) -> io::Result<std::sync::MutexGuard<'_, ()>> {
        self.io_gate
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))
    }
    /// Issue #1407: comparing files with their expected state waits for any
    /// Papyrus writer between its write and `refresh_expected`; otherwise a
    /// background save looks external. The order io_gate -> event_gate matches
    /// verify_and_repair. Audits (admitting writes) already hold io_gate.
    fn validation_io(
        &self,
        admit_plugin_writes: bool,
    ) -> io::Result<Option<std::sync::MutexGuard<'_, ()>>> {
        if admit_plugin_writes {
            Ok(None)
        } else {
            self.lock_io().map(Some)
        }
    }
    pub(crate) fn reconcile_external(&self, admit_plugin_writes: bool) -> io::Result<()> {
        let _io = self.validation_io(admit_plugin_writes)?;
        let _gate = self
            .event_gate
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let batch = match self
            .events
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?
            .drain()
        {
            Ok(batch) => batch,
            Err(error) => {
                if !admit_plugin_writes {
                    let _ = self.latch(&error.to_string());
                }
                return Err(error);
            }
        };
        self.apply_events(batch, admit_plugin_writes)?;
        if admit_plugin_writes {
            Ok(())
        } else {
            self.validate_pending_expected()
        }
    }
    pub(crate) fn external_barrier(&self, admit_plugin_writes: bool) -> io::Result<()> {
        let _io = self.validation_io(admit_plugin_writes)?;
        let _gate = self
            .event_gate
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        // drain calls FSEventStreamFlushSync, which returns only after every
        // event that had already occurred reached the callback. With
        // IgnoreSelf enabled this is the exact external-event boundary; a
        // self-generated marker would deliberately never be delivered.
        #[allow(unused_mut)]
        let mut batch = match self
            .events
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?
            .drain()
        {
            Ok(batch) => batch,
            Err(error) => {
                if !admit_plugin_writes {
                    let _ = self.latch(&error.to_string());
                }
                return Err(error);
            }
        };
        #[cfg(test)]
        if admit_plugin_writes {
            for (path, bytes) in
                AUDIT_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
            {
                if let Some(bytes) = bytes {
                    fs::write(&path, bytes)?;
                }
                batch.paths.insert(path, 0);
            }
        }
        self.apply_events(batch, admit_plugin_writes)?;
        if admit_plugin_writes {
            Ok(())
        } else {
            self.validate_pending_expected()
        }
    }
    pub(crate) fn latch(&self, error: &str) -> io::Result<()> {
        *self
            .refusal
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))? = Some(error.into());
        fs::write(&self.refusal_file, error)?;
        crate::library_fs::sync_path_unwrapped(&self.refusal_file)?;
        crate::library_fs::sync_path_unwrapped(self.refusal_file.parent().expect("refusal parent"))
    }
    pub(crate) fn begin_audit(&self) -> io::Result<()> {
        let _gate = self
            .event_gate
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        self.latch(AUDIT_INCOMPLETE_REFUSAL)?;
        *self
            .events
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))? = events::Watch::open(&self.root, None)?;
        Ok(())
    }
    pub(crate) fn finish_audit(&self) -> io::Result<()> {
        self.external_barrier(true)?;
        fs::remove_file(&self.refusal_file)?;
        crate::library_fs::sync_path_unwrapped(
            self.refusal_file.parent().expect("refusal parent"),
        )?;
        *self
            .refusal
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))? = None;
        Ok(())
    }
    fn apply_events(&self, batch: events::Batch, audit: bool) -> io::Result<()> {
        if !audit {
            if let Some(error) = self
                .refusal
                .lock()
                .map_err(|e| io::Error::other(e.to_string()))?
                .as_ref()
            {
                return Err(io::Error::other(error.clone()));
            }
        }
        let result = self.apply_event_paths(batch);
        if let Err(error) = &result {
            self.latch(&error.to_string())?;
        }
        result
    }
    fn apply_event_paths(&self, batch: events::Batch) -> io::Result<()> {
        if let Some(error) = batch.error {
            return Err(io::Error::other(error));
        }
        let authority = self
            .authority
            .read()
            .map_err(|e| io::Error::other(e.to_string()))?
            .clone();
        for (path, _) in batch.paths {
            let Ok(relative) = path.strip_prefix(&self.root) else {
                continue;
            };
            if relative.as_os_str().is_empty() || crate::protected_library::excluded(relative) {
                continue;
            }
            if let Some(authority) = &authority {
                let dirty = self.is_dirty(relative)?;
                if dirty && self.matches_expected(relative)? {
                    continue;
                }
                authority.reconcile(relative, &path)?;
                if dirty {
                    return Err(io::Error::other(INTEGRITY_COLLISION_REFUSAL));
                }
            }
        }
        let mut cursor = self
            .cursor
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        if *cursor != batch.cursor {
            let temporary = self.cursor_file.with_extension("tmp");
            fs::write(&temporary, batch.cursor.to_string())?;
            crate::library_fs::sync_path_unwrapped(&temporary)?;
            fs::rename(&temporary, &self.cursor_file)?;
            crate::library_fs::sync_path_unwrapped(
                self.cursor_file.parent().expect("cursor parent"),
            )?;
            *cursor = batch.cursor;
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn test_events(&self, paths: BTreeMap<PathBuf, u32>) -> io::Result<()> {
        let cursor = *self.cursor.lock().unwrap();
        self.apply_events(
            events::Batch {
                paths,
                cursor,
                error: None,
            },
            false,
        )
    }
    pub(crate) fn set_publisher(
        &self,
        library: &Arc<crate::protected_library::ProtectedLibrary>,
        gate: Arc<tokio::sync::Mutex<()>>,
    ) {
        *self.publisher.write().expect("library publisher") = Some((Arc::downgrade(library), gate));
    }
    pub(crate) fn set_authority(
        &self,
        authority: Option<Arc<dyn ReadAuthority>>,
    ) -> io::Result<()> {
        if authority.is_none() {
            *self
                .publisher
                .write()
                .map_err(|error| io::Error::other(error.to_string()))? = None;
        }
        *self
            .authority
            .write()
            .map_err(|error| io::Error::other(error.to_string()))? = authority;
        Ok(())
    }

    pub(crate) fn checkpoint(&self) -> io::Result<u64> {
        Ok(self
            .pending
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?
            .sequence)
    }

    pub(crate) fn snapshot(&self) -> io::Result<BTreeMap<PathBuf, u64>> {
        Ok(self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .paths
            .clone())
    }

    pub(crate) fn is_dirty(&self, relative: &Path) -> io::Result<bool> {
        Ok(self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .trusted
            .contains(relative))
    }

    pub(crate) fn has_integrity_collision_refusal(&self) -> io::Result<bool> {
        let refusal = self
            .refusal
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .as_deref()
            .map(str::to_owned);
        Ok(matches!(
            refusal.as_deref(),
            Some(INTEGRITY_COLLISION_REFUSAL | PREDECESSOR_INTEGRITY_COLLISION_REFUSAL)
        ))
    }

    pub(crate) fn has_event_history_refusal(&self) -> io::Result<bool> {
        Ok(matches!(
            self.refusal
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?
                .as_deref(),
            Some(
                NATIVE_EVENT_HISTORY_REFUSAL
                    | NATIVE_WATCH_STOPPED_REFUSAL
                    | NATIVE_WATCH_TIMEOUT_REFUSAL
            )
        ))
    }

    /// Issue #1575 / #2459: the refusals that only a complete audit can clear
    /// and that carry no sign of an outside change: lost native history, a
    /// stopped or timed-out native watcher, and an audit of Papyrus's own that
    /// never finished.
    pub(crate) fn has_self_audit_refusal(&self) -> io::Result<bool> {
        Ok(matches!(
            self.refusal
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?
                .as_deref(),
            Some(
                NATIVE_EVENT_HISTORY_REFUSAL
                    | NATIVE_WATCH_STOPPED_REFUSAL
                    | NATIVE_WATCH_TIMEOUT_REFUSAL
                    | AUDIT_INCOMPLETE_REFUSAL
            )
        ))
    }

    /// Issue #1591 / DET-PAP-341: a pending path that still holds exactly the
    /// state Papyrus recorded after its own mutation. A collision repair keeps
    /// such paths and publishes them instead of setting them aside.
    pub(crate) fn holds_own_state(&self, relative: &Path) -> io::Result<bool> {
        Ok(self.is_dirty(relative)? && self.matches_expected(relative)?)
    }

    fn matches_expected(&self, relative: &Path) -> io::Result<bool> {
        let expected = self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .expected
            .get(relative)
            .cloned();
        match expected {
            Some(expected) => Ok(expected_state(&self.root.join(relative))? == expected),
            None => Ok(false),
        }
    }

    /// Recheck only Papyrus-enrolled mutations before publication. FSEvents
    /// may coalesce a Papyrus write and an immediate child-process overwrite
    /// into one self-tagged event; the expected-state map closes that race
    /// without inventorying any unchanged library path.
    fn validate_pending_expected(&self) -> io::Result<()> {
        let expected = self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .expected
            .clone();
        if expected.is_empty() {
            return Ok(());
        }
        let authority = self
            .authority
            .read()
            .map_err(|error| io::Error::other(error.to_string()))?
            .clone();
        let Some(authority) = authority else {
            return Ok(());
        };
        for (relative, expected) in expected {
            let local = self.root.join(&relative);
            if expected_state(&local).is_ok_and(|actual| actual == expected) {
                continue;
            }
            authority.reconcile(&relative, &local)?;
            let error = io::Error::other(INTEGRITY_COLLISION_REFUSAL);
            self.latch(INTEGRITY_COLLISION_REFUSAL)?;
            return Err(error);
        }
        Ok(())
    }

    /// The enrolment sequence before a mutation; `refresh_expected` takes it.
    fn sequence(&self) -> io::Result<u64> {
        Ok(self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .sequence)
    }

    fn mark_writer(&self, relative: &Path) -> io::Result<()> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        if pending.paths.contains_key(relative) {
            pending.writers.insert(relative.into());
        }
        Ok(())
    }

    /// Issue #1562 / DET-PAP-341: record the expected state of the paths
    /// enrolled since `since` (the mutation that just finished) and of the
    /// paths still written through a handle. Every other pending path keeps
    /// the state its own mutation recorded, so a write costs what it touched,
    /// not everything uncommitted, and a later write cannot adopt an external
    /// change to an unrelated pending path as expected.
    fn refresh_expected(&self, since: u64) -> io::Result<()> {
        let paths = {
            let pending = self
                .pending
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?;
            pending
                .paths
                .iter()
                .filter(|(path, sequence)| **sequence > since || pending.writers.contains(*path))
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>()
        };
        let states = paths
            .into_iter()
            .map(|path| expected_state(&self.root.join(&path)).map(|state| (path, state)))
            .collect::<io::Result<Vec<_>>>()?;
        let mut pending = self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        for (path, state) in states {
            if pending.paths.contains_key(&path) {
                pending.expected.insert(path, state);
            }
        }
        Ok(())
    }

    pub(crate) fn record(&self, relative: &Path) -> io::Result<()> {
        self.record_many(&[relative])
    }

    /// REQ-PAP-346 / DET-PAP-341 (issue #1733): enrol several paths with one
    /// journal flush. Every new path is a durable journal line before this
    /// returns, exactly as with `record`.
    pub(crate) fn record_many(&self, relatives: &[&Path]) -> io::Result<()> {
        let mut enrolled = Vec::with_capacity(relatives.len());
        for relative in relatives {
            validate_relative(relative)?;
            if !crate::protected_library::excluded(relative) {
                enrolled.push(*relative);
            }
        }
        if enrolled.is_empty() {
            return Ok(());
        }
        let mut pending = self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        // Issue #1562: every pending path is already a durable journal line
        // (appended here, kept by `acknowledge`, reloaded by `open`), so
        // enrolling it again only advances its version. New paths cost one
        // full flush together; the directory entry is flushed only with a
        // new file.
        let mut lines = Vec::new();
        let mut fresh = BTreeSet::new();
        for relative in &enrolled {
            if !pending.paths.contains_key(*relative) && fresh.insert(*relative) {
                serde_json::to_writer(&mut lines, relative)
                    .map_err(|error| io::Error::other(error.to_string()))?;
                lines.push(b'\n');
            }
        }
        if !lines.is_empty() {
            let created = !self.file.try_exists()?;
            let mut options = fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&self.file)?;
            #[cfg(windows)]
            crate::private_fs::owner_only_file(&self.file)?;
            file.write_all(&lines)?;
            file.sync_all()?;
            #[cfg(test)]
            JOURNAL_FLUSHES.with(|flushes| flushes.set(flushes.get() + 1));
            if created {
                // The journal's directory entry must also survive a
                // first-write crash.
                crate::library_fs::sync_path_unwrapped(
                    self.file.parent().expect("journal parent"),
                )?;
                #[cfg(test)]
                JOURNAL_FLUSHES.with(|flushes| flushes.set(flushes.get() + 1));
            }
        }
        for relative in enrolled {
            pending.sequence = pending
                .sequence
                .checked_add(1)
                .ok_or_else(|| io::Error::other("library write sequence exhausted"))?;
            let sequence = pending.sequence;
            pending.paths.insert(relative.into(), sequence);
            pending.trusted.insert(relative.into());
        }
        Ok(())
    }

    /// Clear only versions included in the durable publication. A background
    /// write arriving after the snapshot remains enrolled for the next commit.
    pub(crate) fn acknowledge(&self, committed: &BTreeMap<PathBuf, u64>) -> io::Result<()> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        let remaining: BTreeMap<_, _> = pending
            .paths
            .iter()
            .filter(|(path, version)| committed.get(*path) != Some(*version))
            .map(|(path, version)| (path.clone(), *version))
            .collect();
        let temporary = self.file.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary)?;
        for path in remaining.keys() {
            serde_json::to_writer(&mut file, path)
                .map_err(|error| io::Error::other(error.to_string()))?;
            file.write_all(b"\n")?;
        }
        file.sync_all()?;
        fs::rename(&temporary, &self.file)?;
        crate::library_fs::sync_path_unwrapped(self.file.parent().expect("journal parent"))?;
        pending.paths = remaining;
        let retained: BTreeSet<_> = pending.paths.keys().cloned().collect();
        pending.trusted.retain(|path| retained.contains(path));
        pending.expected.retain(|path, _| retained.contains(path));
        pending.writers.retain(|path| retained.contains(path));
        Ok(())
    }
}

#[cfg(test)]
thread_local! {static EXPECTED_READS:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
#[cfg(test)]
thread_local! {static JOURNAL_FLUSHES:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
/// Journal flushes on this thread since the last call (issue #1728).
#[cfg(test)]
pub(crate) fn take_journal_flushes() -> usize {
    JOURNAL_FLUSHES.with(|flushes| flushes.replace(0))
}
fn expected_state(path: &Path) -> io::Result<ExpectedState> {
    #[cfg(test)]
    EXPECTED_READS.with(|reads| reads.set(reads.get() + 1));
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ExpectedState::Missing),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() {
        return Err(io::Error::other(
            "symbolic links cannot become expected protected library state",
        ));
    }
    if metadata.is_dir() {
        return Ok(ExpectedState::Directory);
    }
    if !metadata.is_file() {
        return Err(io::Error::other(
            "protected library entries must be files or directories",
        ));
    }
    let bytes = fs::read(path)?;
    Ok(ExpectedState::File {
        length: bytes.len() as u64,
        sha256: Sha256::digest(&bytes).into(),
    })
}

fn validate_relative(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(io::Error::other("library journal path is not canonical"));
    }
    Ok(())
}

fn absolute(path: &Path) -> io::Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    // Resolving the root/parent prevents aliases such as /var vs /private/var
    // from evading enrollment. The final component may not exist yet.
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        return Ok(absolute(parent)?.join(name));
    }
    Ok(path)
}

fn owner(path: &Path) -> io::Result<Option<(Arc<Journal>, PathBuf)>> {
    let Some(roots) = ROOTS.get() else {
        return Ok(None);
    };
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    // macOS canonicalizes its system temporary aliases when a storage handle
    // is installed. Stores already opened through /var or /tmp must still enroll.
    // Do not resolve arbitrary user symlinks: the checks below must reject them.
    #[cfg(target_os = "macos")]
    let path = if let Ok(relative) = path.strip_prefix("/var") {
        Path::new("/private/var").join(relative)
    } else if let Ok(relative) = path.strip_prefix("/tmp") {
        Path::new("/private/tmp").join(relative)
    } else {
        path
    };
    for journal in roots
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?
        .iter()
        .filter_map(Weak::upgrade)
    {
        if let Ok(relative) = path
            .strip_prefix(&journal.root)
            .or_else(|_| path.strip_prefix(&journal.supplied_root))
        {
            if !relative.as_os_str().is_empty() && !crate::protected_library::excluded(relative) {
                validate_relative(relative)?;
                let mut check = journal.root.clone();
                for component in relative.components() {
                    check.push(component);
                    if fs::symlink_metadata(&check).is_ok_and(|m| m.file_type().is_symlink()) {
                        return Err(io::Error::other(
                            "symbolic links cannot redirect protected library entries",
                        ));
                    }
                }
                return Ok(Some((journal.clone(), relative.to_path_buf())));
            }
        }
    }
    Ok(None)
}

pub(crate) fn publisher(path: &Path) -> io::Result<Option<ActivePublisher>> {
    let Some((journal, _)) = owner(path)? else {
        return Ok(None);
    };
    let binding = journal
        .publisher
        .read()
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(binding
        .as_ref()
        .and_then(|(library, gate)| library.upgrade().map(|library| (library, gate.clone()))))
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): the library-relative path of a
/// directory a journal owns, or `None` outside a protected library root.
pub(crate) fn library_relative(directory: &Path) -> io::Result<Option<PathBuf>> {
    Ok(owner(directory)?.map(|(_, relative)| relative))
}

/// Probe optional maintenance without enrolling or changing a path.
pub(crate) fn ensure_write(path: &Path) -> io::Result<()> {
    if let Some((journal, _)) = owner(path)? {
        if let Some(authority) = journal
            .authority
            .read()
            .map_err(|e| io::Error::other(e.to_string()))?
            .as_ref()
        {
            authority.ensure_write()?;
        }
    }
    Ok(())
}

pub(crate) fn record(path: &Path) -> io::Result<()> {
    if let Some((journal, relative)) = owner(path)? {
        if let Some(authority) = journal
            .authority
            .read()
            .map_err(|e| io::Error::other(e.to_string()))?
            .as_ref()
        {
            authority.ensure_write()?;
        }
        journal.record(&relative)?;
    }
    Ok(())
}

fn record_tree(path: &Path) -> io::Result<()> {
    record(path)?;
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        for entry in fs::read_dir(path)? {
            record_tree(&entry?.path())?;
        }
    }
    Ok(())
}

/// Metadata presence is authenticated membership, not a request for payload bytes.
/// Flush a file or a directory entry to the device after an atomic write
/// (REQ-PAP-252 / DET-PAP-243, issue #1169). On Unix this opens the path and
/// calls `sync_all`, exactly as callers did. Windows refuses both halves of
/// that: a read-only handle cannot be flushed, and a directory cannot be
/// opened as a file. There a file is opened for writing before the flush, and
/// a directory only has to exist, because NTFS journals its entries.
pub fn sync_path(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    #[cfg(windows)]
    {
        windows_sync(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)?.sync_all()
    }
}

/// `sync_path` for callers that opened the path with `std::fs` directly.
pub fn sync_path_unwrapped(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    #[cfg(windows)]
    {
        windows_sync(path)
    }
    #[cfg(not(windows))]
    {
        fs::File::open(path)?.sync_all()
    }
}

#[cfg(windows)]
fn windows_sync(path: &Path) -> io::Result<()> {
    if fs::metadata(path)?.is_dir() {
        return Ok(());
    }
    fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

#[cfg(test)]
mod sync_path_tests {
    use super::*;

    /// UT-PAP-1030 (traces to DET-PAP-236, REQ-PAP-252; issue #1169)
    #[test]
    fn ut_pap_1030_atomic_saves_flush_on_every_platform() {
        // CONFORMANCE: REQ-PAP-252 / UT-PAP-1030
        // COUNTEREXAMPLE: on Windows every atomic save fails with "Access is denied" because the directory is opened as a file, or a CRLF checkout changes the shipped designs' hashes so the packaged app refuses its own designs.
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("records");
        fs::create_dir(&directory).unwrap();
        let temporary = directory.join("record.tmp");
        fs::write(&temporary, b"saved").unwrap();
        let target = directory.join("record.json");
        fs::rename(&temporary, &target).unwrap();
        sync_path(&target).unwrap();
        sync_path(&directory).unwrap();
        sync_path_unwrapped(&target).unwrap();
        sync_path_unwrapped(&directory).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"saved");
        let missing = directory.join("missing");
        assert_eq!(
            sync_path(&missing).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            sync_path_unwrapped(&missing).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn ut_pap_1030_checkouts_keep_lf() {
        let root = std::env::current_dir().unwrap();
        let attributes = fs::read_to_string(root.join(".gitattributes")).unwrap();
        assert!(
            attributes
                .lines()
                .any(|line| line.trim() == "* text=auto eol=lf"),
            "{attributes}"
        );
        let mut pending = vec![root.join("designs"), root.join("skills")];
        let mut checked = 0;
        while let Some(directory) = pending.pop() {
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|extension| {
                    ["json", "md", "html", "css", "yaml"]
                        .iter()
                        .any(|text| extension == *text)
                }) {
                    let bytes = fs::read(&path).unwrap();
                    assert!(
                        !bytes.windows(2).any(|pair| pair == b"\r\n"),
                        "{} has CRLF",
                        path.display()
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "the shipped designs were found");
    }
}

pub fn exists(path: impl AsRef<Path>) -> io::Result<bool> {
    let path = path.as_ref();
    if let Some((journal, relative)) = owner(path)? {
        if !journal.is_dirty(&relative)? {
            let authority = journal
                .authority
                .read()
                .map_err(|error| io::Error::other(error.to_string()))?
                .clone();
            if let Some(authority) = authority {
                return authority.exists(&relative);
            }
        }
    }
    path.try_exists()
}

pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    let path = path.as_ref();
    let binding = owner(path)?;
    let bytes = fs::read(path);
    if let Some((journal, relative)) = binding {
        if !journal.is_dirty(&relative)? {
            let authority = journal
                .authority
                .read()
                .map_err(|error| io::Error::other(error.to_string()))?
                .clone();
            if let Some(authority) = authority {
                return authority.read(&relative, bytes);
            }
        }
    }
    bytes
}
pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
fn mutation<T>(paths: &[&Path], operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    crate::search::changes::with_source_changes(paths, || journaled(paths, operation))
}
// REQ-PAP-346 / DET-PAP-341: preparing directories preserves storage admission
// without pretending an unchanged searchable document was edited.
fn journaled<T>(paths: &[&Path], operation: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let mut journals = BTreeMap::new();
    for path in paths {
        if let Some((journal, _)) = owner(path)? {
            journals.insert(journal.root.clone(), journal);
        }
    }
    let _guards = journals
        .values()
        .map(|journal| journal.lock_io())
        .collect::<io::Result<Vec<_>>>()?;
    let since = journals
        .values()
        .map(|journal| journal.sequence())
        .collect::<io::Result<Vec<_>>>()?;
    let result = operation();
    if result.is_ok() {
        for (journal, since) in journals.values().zip(since) {
            journal.refresh_expected(since)?;
        }
    }
    result
}

pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    let path = path.as_ref();
    mutation(&[path], || {
        record(path)?;
        let result = fs::write(path, bytes);
        record(path)?;
        result
    })
}
pub fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    journaled(&[path], || {
        record(path)?;
        fs::create_dir(path)
    })
}
pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    if path.is_dir() {
        // REQ-PAP-346: legacy inventories omit empty directories. An explicit
        // create request enrolls only its directory, never its unknown children.
        return journaled(&[path], || {
            if !exists(path)? {
                match record(path) {
                    // Existing mkdir-p is a no-op in read-only recovery. It
                    // must not grant this path any new read authority.
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => (),
                    result => result?,
                }
            }
            Ok(())
        });
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        create_dir_all(parent)?;
    }
    journaled(&[path], || {
        record(path)?;
        fs::create_dir_all(path)
    })
}
pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    mutation(&[path], || {
        record(path)?;
        fs::remove_file(path)
    })
}
/// REQ-PAP-346 / DET-PAP-341 (issue #1733): remove many files as one
/// mutation. Every path is enrolled, with one journal flush per journal,
/// before the first file is removed. An error stops the removal; what was
/// removed before it stays enrolled.
pub fn remove_files(paths: &[PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    mutation(&paths, || {
        enrol(&paths)?;
        for path in &paths {
            fs::remove_file(path)?;
        }
        Ok(())
    })
}
/// REQ-PAP-346 / DET-PAP-341 (issue #1728): enrol every path a batch of
/// writes is about to create, with one journal flush per journal, before the
/// first of them is written. A path that is then never written is an
/// enrolled path without a file, as after a removal.
pub fn enrol_files(paths: &[PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    mutation(&paths, || enrol(&paths))
}
fn enrol(paths: &[&Path]) -> io::Result<()> {
    let mut journals = BTreeMap::<PathBuf, (Arc<Journal>, Vec<PathBuf>)>::new();
    for path in paths {
        if let Some((journal, relative)) = owner(path)? {
            journals
                .entry(journal.root.clone())
                .or_insert_with(|| (journal, Vec::new()))
                .1
                .push(relative);
        }
    }
    for (journal, relatives) in journals.values() {
        if let Some(authority) = journal
            .authority
            .read()
            .map_err(|e| io::Error::other(e.to_string()))?
            .as_ref()
        {
            authority.ensure_write()?;
        }
        journal.record_many(&relatives.iter().map(PathBuf::as_path).collect::<Vec<_>>())?;
    }
    Ok(())
}
pub fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    mutation(&[path], || {
        record(path)?;
        fs::remove_dir(path)
    })
}
/// Issue #1169: Windows briefly refuses to move or delete a folder whose files
/// were just written (a scanner or a closing handle still holds one). Wait for
/// at most five seconds before reporting it; elsewhere the call runs once.
fn settled(mut operation: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut attempt = 0;
        loop {
            match operation() {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied && attempt < 50 => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    {
        operation()
    }
}
pub fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    mutation(&[path], || {
        record_tree(path)?;
        settled(|| fs::remove_dir_all(path))
    })
}
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    let from = from.as_ref();
    let to = to.as_ref();
    fn enroll(from: &Path, to: &Path) -> io::Result<()> {
        record(from)?;
        record(to)?;
        if fs::symlink_metadata(from).is_ok_and(|m| m.is_dir()) {
            for child in fs::read_dir(from)? {
                let child = child?;
                enroll(&child.path(), &to.join(child.file_name()))?;
            }
        }
        Ok(())
    }
    mutation(&[from, to], || {
        enroll(from, to)?;
        let result = settled(|| fs::rename(from, to));
        record(from)?;
        record(to)?;
        result
    })
}
pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
    let from = from.as_ref();
    let to = to.as_ref();
    mutation(&[from, to], || {
        let bytes = read(from)?;
        record(to)?;
        fs::write(to, &bytes)?;
        record(to)?;
        Ok(bytes.len() as u64)
    })
}
pub fn hard_link(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    // A mutable hard link could change two paths while enrolling only one.
    if owner(from.as_ref())?.is_some() || owner(to.as_ref())?.is_some() {
        return Err(io::Error::other(
            "hard links cannot alias protected library entries",
        ));
    }
    fs::hard_link(from, to)
}

#[derive(Debug)]
pub struct File {
    inner: fs::File,
    path: PathBuf,
    writer: Option<Arc<OpenWriter>>,
    protected: bool,
    snapshot: Option<ReadSnapshot>,
}

// REQ-PAP-346: keep the bytes that passed the read boundary. A second open
// must never become an unchecked source of payload bytes.
fn read_snapshot(path: &Path, protected: bool) -> io::Result<Option<ReadSnapshot>> {
    if !protected {
        return Ok(None);
    }
    if fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        if !exists(path)? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "directory is not part of the authenticated library",
            ));
        }
        return Ok(None);
    }
    Ok(Some(Arc::new(Mutex::new(io::Cursor::new(read(path)?)))))
}
#[derive(Debug)]
struct OpenWriter(Arc<Journal>);
impl OpenWriter {
    fn new(journal: Arc<Journal>) -> Self {
        journal
            .open_writers
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self(journal)
    }
}
impl Drop for OpenWriter {
    fn drop(&mut self) {
        self.0
            .open_writers
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
impl File {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let binding = owner(path)?;
        let _io = binding
            .as_ref()
            .map(|(journal, _)| journal.lock_io())
            .transpose()?;
        let snapshot = read_snapshot(path, binding.is_some())?;
        let inner = fs::File::open(path)?;
        if binding.is_some() && snapshot.is_none() && !inner.metadata()?.is_dir() {
            return Err(io::Error::other(
                "protected directory changed while opening it",
            ));
        }
        Ok(Self {
            inner,
            path: path.into(),
            writer: None,
            snapshot,
            protected: binding.is_some(),
        })
    }
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
    }
    pub fn create_new(path: impl AsRef<Path>) -> io::Result<Self> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
    }
    pub fn options() -> OpenOptions {
        OpenOptions::new()
    }
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
            path: self.path.clone(),
            writer: self.writer.clone(),
            snapshot: self.snapshot.clone(),
            protected: self.protected,
        })
    }
    fn ensure_stream_write(&self) -> io::Result<()> {
        if self.snapshot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "authenticated read snapshots are read-only",
            ));
        }
        Ok(())
    }
    pub fn sync_all(&self) -> io::Result<()> {
        self.inner.sync_all()
    }
    pub fn sync_data(&self) -> io::Result<()> {
        self.inner.sync_data()
    }
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.inner.metadata()
    }
    pub fn try_lock(&self) -> Result<(), TryLockError> {
        self.inner.try_lock()
    }
    pub fn set_len(&self, size: u64) -> io::Result<()> {
        self.ensure_stream_write()?;
        mutation(&[&self.path], || {
            record(&self.path)?;
            let result = self.inner.set_len(size);
            record(&self.path)?;
            result
        })
    }
}
// Do not expose std::File or a raw descriptor: both would bypass the snapshot.
impl Read for File {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
}
impl Read for &File {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &self.snapshot {
            Some(snapshot) => snapshot
                .lock()
                .map_err(|e| io::Error::other(e.to_string()))?
                .read(buf),
            None => (&self.inner).read(buf),
        }
    }
}
impl Seek for File {
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
        (&*self).seek(position)
    }
}
impl Seek for &File {
    fn seek(&mut self, position: io::SeekFrom) -> io::Result<u64> {
        match &self.snapshot {
            Some(snapshot) => snapshot
                .lock()
                .map_err(|e| io::Error::other(e.to_string()))?
                .seek(position),
            None => (&self.inner).seek(position),
        }
    }
}
impl Write for File {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.ensure_stream_write()?;
        mutation(&[&self.path], || {
            record(&self.path)?;
            let result = self.inner.write(buf);
            record(&self.path)?;
            result
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
impl Write for &File {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.ensure_stream_write()?;
        mutation(&[&self.path], || {
            record(&self.path)?;
            let result = (&self.inner).write(buf);
            record(&self.path)?;
            result
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        (&self.inner).flush()
    }
}
impl From<File> for std::process::Stdio {
    fn from(file: File) -> Self {
        assert!(
            !file.protected,
            "protected library streams cannot become unchecked process descriptors"
        );
        Self::from(file.inner)
    }
}

#[derive(Debug, Clone)]
pub struct OpenOptions {
    inner: fs::OpenOptions,
    writes: bool,
}
impl Default for OpenOptions {
    fn default() -> Self {
        Self::new()
    }
}
impl OpenOptions {
    pub fn new() -> Self {
        Self {
            inner: fs::OpenOptions::new(),
            writes: false,
        }
    }
    pub fn read(&mut self, value: bool) -> &mut Self {
        self.inner.read(value);
        self
    }
    pub fn write(&mut self, value: bool) -> &mut Self {
        self.inner.write(value);
        self.writes |= value;
        self
    }
    pub fn append(&mut self, value: bool) -> &mut Self {
        self.inner.append(value);
        self.writes |= value;
        self
    }
    pub fn truncate(&mut self, value: bool) -> &mut Self {
        self.inner.truncate(value);
        self.writes |= value;
        self
    }
    pub fn create(&mut self, value: bool) -> &mut Self {
        self.inner.create(value);
        self.writes |= value;
        self
    }
    pub fn create_new(&mut self, value: bool) -> &mut Self {
        self.inner.create_new(value);
        self.writes |= value;
        self
    }
    pub fn open(&self, path: impl AsRef<Path>) -> io::Result<File> {
        let path = path.as_ref();
        let operation = || {
            let binding = owner(path)?;
            let _io = binding
                .as_ref()
                .map(|(journal, _)| journal.lock_io())
                .transpose()?;
            let since = binding
                .as_ref()
                .map(|(journal, _)| journal.sequence())
                .transpose()?;
            let snapshot = if self.writes {
                record(path)?;
                None
            } else {
                read_snapshot(path, binding.is_some())?
            };
            let inner = self.inner.open(path)?;
            if self.writes {
                if let (Some((journal, relative)), Some(since)) = (&binding, since) {
                    journal.mark_writer(relative)?;
                    journal.refresh_expected(since)?;
                }
            }
            if !self.writes
                && binding.is_some()
                && snapshot.is_none()
                && !inner.metadata()?.is_dir()
            {
                return Err(io::Error::other(
                    "protected directory changed while opening it",
                ));
            }
            let writer = if self.writes {
                binding
                    .as_ref()
                    .map(|(journal, _)| Arc::new(OpenWriter::new(journal.clone())))
            } else {
                None
            };
            Ok(File {
                inner,
                path: path.into(),
                writer,
                snapshot,
                protected: binding.is_some(),
            })
        };
        if self.writes {
            crate::search::changes::with_source_change(path, operation)
        } else {
            operation()
        }
    }
}
#[cfg(unix)]
impl std::os::unix::fs::OpenOptionsExt for OpenOptions {
    fn mode(&mut self, mode: u32) -> &mut Self {
        self.inner.mode(mode);
        self
    }
    fn custom_flags(&mut self, flags: i32) -> &mut Self {
        self.inner.custom_flags(flags);
        self
    }
}

// These tests open the protected library's change journal, which the first
// Windows release defers (REQ-PAP-413, issue #1164).
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_628_authenticated_handle_keeps_checked_bytes_and_cursor() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an external overwrite after open changes bytes
        // returned by the authenticated handle, seek or its shared clone.
        struct Authority;
        impl ReadAuthority for Authority {
            fn ensure_write(&self) -> io::Result<()> {
                Ok(())
            }
            fn exists(&self, relative: &Path) -> io::Result<bool> {
                Ok(relative == Path::new("content"))
            }
            fn read(&self, _: &Path, bytes: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
                let bytes = bytes?;
                if bytes != b"verified content" {
                    return Err(io::Error::other("unverified bytes"));
                }
                Ok(bytes)
            }
        }
        for options in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            fs::create_dir(&cache).unwrap();
            let journal = Journal::open(&cache, &root.path().join("support")).unwrap();
            journal.set_authority(Some(Arc::new(Authority))).unwrap();
            let path = cache.join("content");
            fs::write(&path, b"verified content").unwrap();
            let mut file = if options {
                OpenOptions::new().read(true).open(&path)
            } else {
                File::open(&path)
            }
            .unwrap();
            let mut clone = file.try_clone().unwrap();
            fs::write(&path, b"external overwrite").unwrap();
            let mut prefix = [0; 9];
            file.read_exact(&mut prefix).unwrap();
            assert_eq!(&prefix, b"verified ");
            let mut suffix = String::new();
            clone.read_to_string(&mut suffix).unwrap();
            assert_eq!(suffix, "content");
            let replacement = cache.join("replacement");
            fs::write(&replacement, b"replacement inode").unwrap();
            fs::rename(replacement, &path).unwrap();
            let mut shared = &file;
            shared.seek(io::SeekFrom::Start(0)).unwrap();
            let mut bytes = Vec::new();
            shared.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"verified content");
            assert_eq!(clone.stream_position().unwrap(), 16);
            assert!(
                std::panic::catch_unwind(|| std::process::Stdio::from(clone)).is_err(),
                "protected descriptor export must refuse"
            );
            assert!(file.write_all(b"wrong").is_err());
            assert!(file.set_len(0).is_err());
            assert!(
                journal.snapshot().unwrap().is_empty(),
                "refused snapshot mutation must not enroll a write"
            );
            assert_eq!(fs::read(&path).unwrap(), b"replacement inode");
        }
    }

    #[test]
    fn ut_pap_628_unprotected_and_enrolled_streams_remain_live() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: snapshot isolation accidentally makes unprotected
        // or authorized writable streams read stale bytes or lose writes.
        for protected in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            fs::create_dir(&cache).unwrap();
            let journal =
                protected.then(|| Journal::open(&cache, &root.path().join("support")).unwrap());
            let path = cache.join("stream");
            fs::write(&path, b"before").unwrap();
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            file.write_all(b"after!").unwrap();
            file.seek(io::SeekFrom::Start(0)).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            assert_eq!(text, "after!");
            drop(file);
            assert_eq!(fs::read(&path).unwrap(), b"after!");
            if let Some(journal) = journal {
                assert!(journal
                    .snapshot()
                    .unwrap()
                    .contains_key(Path::new("stream")));
            } else {
                let mut plain = File::open(&path).unwrap();
                fs::write(&path, b"live!!").unwrap();
                let mut text = String::new();
                plain.read_to_string(&mut text).unwrap();
                assert_eq!(text, "live!!");
            }
        }
    }

    #[test]
    fn ut_pap_628_directory_sync_is_not_a_payload_read() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: opening a protected package directory for fsync
        // reads/quarantines it as payload or admits an unknown directory.
        struct Authority;
        impl ReadAuthority for Authority {
            fn ensure_write(&self) -> io::Result<()> {
                Ok(())
            }
            fn exists(&self, relative: &Path) -> io::Result<bool> {
                Ok(relative == Path::new("known"))
            }
            fn read(&self, relative: &Path, _: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
                assert_eq!(
                    relative,
                    Path::new("unknown/child"),
                    "directory must never be read as payload"
                );
                Err(io::Error::new(io::ErrorKind::NotFound, "unknown child"))
            }
        }
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        fs::create_dir(&cache).unwrap();
        fs::create_dir(cache.join("known")).unwrap();
        fs::create_dir(cache.join("unknown")).unwrap();
        let journal = Journal::open(&cache, &root.path().join("support")).unwrap();
        journal.set_authority(Some(Arc::new(Authority))).unwrap();
        File::open(cache.join("known")).unwrap().sync_all().unwrap();
        OpenOptions::new()
            .read(true)
            .open(cache.join("known"))
            .unwrap()
            .sync_all()
            .unwrap();
        assert!(File::open(cache.join("unknown")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(cache.join("known"), cache.join("alias")).unwrap();
            assert!(File::open(cache.join("alias")).is_err());
        }
        assert!(journal.snapshot().unwrap().is_empty());
        assert!(cache.join("known").is_dir());
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: creating an existing omitted directory grants its
        // unknown children authority or journals every repeated no-op.
        create_dir_all(cache.join("unknown")).unwrap();
        let enrolled = journal.snapshot().unwrap();
        assert_eq!(
            enrolled.keys().cloned().collect::<Vec<_>>(),
            vec![PathBuf::from("unknown")]
        );
        create_dir_all(cache.join("unknown")).unwrap();
        create_dir_all(cache.join("known")).unwrap();
        assert_eq!(journal.snapshot().unwrap(), enrolled);
        File::open(cache.join("unknown"))
            .unwrap()
            .sync_all()
            .unwrap();
        fs::write(cache.join("unknown/child"), b"external").unwrap();
        assert_eq!(
            read(cache.join("unknown/child")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(journal.snapshot().unwrap(), enrolled);
        struct ReadOnly;
        impl ReadAuthority for ReadOnly {
            fn ensure_write(&self) -> io::Result<()> {
                Err(io::ErrorKind::PermissionDenied.into())
            }
            fn exists(&self, _: &Path) -> io::Result<bool> {
                Ok(false)
            }
            fn read(&self, _: &Path, _: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
                panic!("no payload reads")
            }
        }
        fs::create_dir(cache.join("omitted")).unwrap();
        journal.set_authority(Some(Arc::new(ReadOnly))).unwrap();
        create_dir_all(cache.join("omitted")).unwrap();
        assert_eq!(journal.snapshot().unwrap(), enrolled);
        assert!(File::open(cache.join("omitted")).is_err());
    }

    #[test]
    fn ut_pap_628_event_history_refusal_survives_empty_retry() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: consuming the dropped-history event permits the next
        // empty event batch to authorize publication without a full audit.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let journal = Journal::open(&root, &temp.path().join("support")).unwrap();
        let error = NATIVE_EVENT_HISTORY_REFUSAL.to_string();
        assert!(journal
            .apply_events(
                events::Batch {
                    error: Some(error.clone()),
                    ..Default::default()
                },
                false
            )
            .is_err());
        for _ in 0..2 {
            assert_eq!(
                journal
                    .apply_events(events::Batch::default(), false)
                    .unwrap_err()
                    .to_string(),
                error
            );
        }
        drop(journal);
        let journal = Journal::open(&root, &temp.path().join("support")).unwrap();
        assert!(journal.has_event_history_refusal().unwrap());
        assert_eq!(
            journal.reconcile_external(false).unwrap_err().to_string(),
            error
        );
        journal.begin_audit().unwrap();
        journal.finish_audit().unwrap();
        journal.reconcile_external(false).unwrap();
        assert!(!journal.refusal_file.exists());
    }

    #[test]
    fn ut_pap_629_native_stream_suppresses_self_before_delivery() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
        // COUNTEREXAMPLE: Papyrus asks macOS to enqueue its own catalogue
        // rebuild, so derived work can exhaust the integrity event stream.
        #[cfg(target_os = "macos")]
        {
            let flags = events::stream_flags();
            assert_ne!(flags & 0x08, 0, "IgnoreSelf must be requested");
            assert_eq!(flags & 0x20, 0, "MarkSelf queues the events too late");
            assert_ne!(flags & 0x10, 0, "external file events stay precise");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn ut_pap_629_invalid_native_cursor_enters_automatic_audit_path() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
        // COUNTEREXAMPLE: a cursor from a replaced or reset FSEvents history
        // aborts startup instead of reopening safely for a complete audit.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        let support = temp.path().join("support");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&support).unwrap();
        fs::write(
            support.join(".papyrus-library-event-cursor"),
            u64::MAX.to_string(),
        )
        .unwrap();
        let journal = Journal::open(&root, &support).expect("startup reopens current history");
        assert!(journal.has_event_history_refusal().unwrap());
        assert_eq!(
            fs::read_to_string(support.join(".papyrus-library-event-refusal")).unwrap(),
            NATIVE_EVENT_HISTORY_REFUSAL
        );
        assert_ne!(
            fs::read_to_string(support.join(".papyrus-library-event-cursor")).unwrap(),
            u64::MAX.to_string()
        );
    }

    #[test]
    fn ut_pap_628_read_only_admission_and_open_writer_barrier() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: publication accepts a partially written open file,
        // or a background writer changes bytes while storage is read-only.
        struct ReadOnly;
        impl ReadAuthority for ReadOnly {
            fn exists(&self, _: &Path) -> io::Result<bool> {
                Ok(false)
            }
            fn ensure_write(&self) -> io::Result<()> {
                Err(io::Error::new(io::ErrorKind::PermissionDenied, "read-only"))
            }
            fn read(&self, _: &Path, bytes: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
                bytes
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let journal = Journal::open(&root, &temp.path().join("support")).unwrap();
        let path = root.join("object");
        let mut writer = File::create(&path).unwrap();
        writer.write_all(b"complete").unwrap();
        let clone = writer.try_clone().unwrap();
        assert!(journal.ensure_closed_writers().is_err());
        drop(writer);
        assert!(journal.ensure_closed_writers().is_err());
        drop(clone);
        journal.ensure_closed_writers().unwrap();
        journal.set_authority(Some(Arc::new(ReadOnly))).unwrap();
        for result in [
            write(&path, b"bad"),
            remove_file(&path),
            rename(&path, root.join("renamed")),
            File::create(&path).map(|_| ()),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        assert_eq!(fs::read(&path).unwrap(), b"complete");
        assert!(!root.join("renamed").exists());
        assert!(create_dir(root.join("new")).is_err());
        assert!(!root.join("new").exists());
    }

    #[test]
    fn ut_pap_628_journal_enrolls_writers_and_recovers_pending_paths() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a rename, append or background write escapes the journal, or acknowledging an older snapshot forgets newer bytes.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let support = temp.path().join("support");
        let journal = Journal::open(&root, &support).unwrap();
        write(root.join("one"), b"one").unwrap();
        let snapshot = journal.snapshot().unwrap();
        assert!(snapshot.contains_key(Path::new("one")));
        let mut file = OpenOptions::new()
            .append(true)
            .open(root.join("one"))
            .unwrap();
        file.write_all(b"two").unwrap();
        drop(file);
        journal.acknowledge(&snapshot).unwrap();
        assert!(journal.is_dirty(Path::new("one")).unwrap());
        create_dir_all(root.join("folder/sub")).unwrap();
        write(root.join("folder/sub/a"), b"a").unwrap();
        rename(root.join("folder"), root.join("moved")).unwrap();
        let snapshot = journal.snapshot().unwrap();
        for p in [
            "folder",
            "folder/sub",
            "folder/sub/a",
            "moved",
            "moved/sub",
            "moved/sub/a",
        ] {
            assert!(snapshot.contains_key(Path::new(p)), "{p}");
        }
        drop(journal);
        let journal = Journal::open(&root, &support).unwrap();
        assert_eq!(
            journal.snapshot().unwrap().keys().collect::<Vec<_>>(),
            snapshot.keys().collect::<Vec<_>>()
        );
        let current = journal.snapshot().unwrap();
        journal.acknowledge(&current).unwrap();
        assert!(journal.snapshot().unwrap().is_empty());
        assert_eq!(read(root.join("one")).unwrap(), b"onetwo");
        assert!(hard_link(root.join("one"), root.join("alias")).is_err());
        assert!(journal.record(Path::new("../escape")).is_err());
    }

    #[test]
    fn ut_pap_948_a_write_refreshes_only_what_it_touched() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-948
        // COUNTEREXAMPLE: every library write rereads and hashes every path
        // pending since the last commit, so a long uncommitted run such as an
        // identity move grows quadratically (issue #1562), or a later write
        // adopts an external change to an unrelated pending path as expected.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let journal = Journal::open(&root, &temp.path().join("support")).unwrap();
        let reads = || EXPECTED_READS.with(|reads| reads.replace(0));
        let mut costs = Vec::new();
        for count in [10, 400] {
            for index in 0..count {
                write(root.join(format!("page-{count}-{index}")), b"page").unwrap();
            }
            reads();
            write(root.join(format!("probe-{count}")), b"probe").unwrap();
            costs.push(reads());
        }
        assert_eq!(
            costs[0], costs[1],
            "one write's cost follows the pending count"
        );
        assert!(costs[1] <= 2, "{costs:?}");
        // A new path costs one journal flush; a path already pending costs none,
        // and a crash still recovers both from the journal.
        let flushes = || JOURNAL_FLUSHES.with(|flushes| flushes.replace(0));
        flushes();
        write(root.join("fresh"), b"1").unwrap();
        assert_eq!(flushes(), 1);
        let before = journal.snapshot().unwrap()[Path::new("fresh")];
        write(root.join("fresh"), b"2").unwrap();
        assert_eq!(flushes(), 0);
        assert!(journal.snapshot().unwrap()[Path::new("fresh")] > before);
        let durable =
            fs::read_to_string(temp.path().join("support/.papyrus-library-changes.jsonl")).unwrap();
        assert_eq!(durable.matches("\"fresh\"").count(), 1);
        // A handle keeps writing after it was enrolled; later writes refresh it.
        let mut handle = OpenOptions::new()
            .write(true)
            .create(true)
            .open(root.join("log"))
            .unwrap();
        handle.write_all(b"appended").unwrap();
        write(root.join("after-log"), b"x").unwrap();
        assert!(journal.matches_expected(Path::new("log")).unwrap());
        drop(handle);
        // An external change to an earlier pending path stays unexpected.
        std::fs::write(root.join("page-10-0"), b"external").unwrap();
        write(root.join("later"), b"later").unwrap();
        assert!(!journal.matches_expected(Path::new("page-10-0")).unwrap());
        assert!(journal.matches_expected(Path::new("later")).unwrap());
    }

    #[test]
    fn ut_pap_1075_remove_files_enrols_every_path_with_one_journal_flush() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1075
        // COUNTEREXAMPLE: each removed file costs its own journal flush, or a
        // file is removed before its path is durable in the journal.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        fs::create_dir(&root).unwrap();
        let support = temp.path().join("support");
        let journal = Journal::open(&root, &support).unwrap();
        let flushes = || JOURNAL_FLUSHES.with(|flushes| flushes.replace(0));
        let pages: Vec<PathBuf> = (0..200).map(|n| root.join(format!("page-{n}"))).collect();
        for page in &pages {
            write(page, b"page").unwrap();
        }
        let written = journal.snapshot().unwrap();
        assert_eq!(written.len(), 200);
        journal.acknowledge(&written).unwrap();
        assert!(journal.snapshot().unwrap().is_empty());
        flushes();
        remove_files(&pages).unwrap();
        assert_eq!(flushes(), 1, "one journal flush for all 200 paths");
        assert!(pages.iter().all(|page| !page.exists()));
        let pending = journal.snapshot().unwrap();
        assert_eq!(pending.len(), 200);
        assert!((0..200).all(|n| pending.contains_key(Path::new(&format!("page-{n}")))));
        // The journal file itself names every path: a crash recovers them.
        let durable = fs::read_to_string(support.join(".papyrus-library-changes.jsonl")).unwrap();
        assert_eq!(durable.lines().count(), 200);
        assert!((0..200).all(|n| durable.contains(&format!("\"page-{n}\"\n"))));
        // A single removal still costs one flush, and nothing for a pending path.
        journal.acknowledge(&pending).unwrap();
        write(root.join("single"), b"1").unwrap();
        journal.acknowledge(&journal.snapshot().unwrap()).unwrap();
        flushes();
        remove_file(root.join("single")).unwrap();
        assert_eq!(flushes(), 1);
        write(root.join("again"), b"1").unwrap();
        flushes();
        remove_files(&[root.join("again")]).unwrap();
        assert_eq!(flushes(), 0, "a pending path is already a journal line");
        // An error stops the removal; every given path is enrolled first.
        journal.acknowledge(&journal.snapshot().unwrap()).unwrap();
        for name in ["a", "c"] {
            write(root.join(name), b"1").unwrap();
        }
        journal.acknowledge(&journal.snapshot().unwrap()).unwrap();
        flushes();
        let error =
            remove_files(&[root.join("a"), root.join("missing"), root.join("c")]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(flushes(), 1);
        assert!(!root.join("a").exists() && root.join("c").exists());
        let pending = journal.snapshot().unwrap();
        assert!(["a", "missing", "c"]
            .iter()
            .all(|name| pending.contains_key(Path::new(name))));
        // Nothing to remove costs nothing; paths outside a journal are removed.
        flushes();
        remove_files(&[]).unwrap();
        assert_eq!(flushes(), 0);
        let outside = temp.path().join("outside");
        std::fs::write(&outside, b"1").unwrap();
        remove_files(std::slice::from_ref(&outside)).unwrap();
        assert!(!outside.exists());
        assert_eq!(flushes(), 0);
    }

    #[test]
    fn ut_pap_1273_native_fixture_stall_bound_allows_slow_progress() {
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-1273
        // COUNTEREXAMPLE: a fixed 60-second wall-clock cap aborts a healthy
        // watched-stream wait, unrelated volume-wide OS event activity with no
        // watched-stream progress extends last_progress and hangs forever, or a
        // missing foreign path escapes rejection after the marker arrives.
        use std::time::{Duration, Instant};
        let started = Instant::now();
        let stall = Duration::from_secs(15);
        let mut cursor = 100u64;
        let mut last_progress = started;

        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1273
        // Unrelated volume-wide OS activity with no watched-stream progress
        // does not extend last_progress and trips the 15-second stall window.
        let idle_now = started + stall;
        assert!(!fixture_advance_progress(
            false,
            cursor,
            &mut cursor,
            idle_now,
            &mut last_progress,
        ));
        assert_eq!(cursor, 100);
        assert_eq!(last_progress, started);
        assert!(fixture_live_timed_out(
            false,
            None,
            idle_now,
            last_progress,
            stall,
        ));

        // Watched-stream cursor advance past 60s total elapsed resets progress
        // and keeps waiting within the 15-second stall window.
        let late_now = started + Duration::from_secs(120);
        assert!(fixture_advance_progress(
            false,
            105,
            &mut cursor,
            late_now,
            &mut last_progress,
        ));
        assert_eq!(cursor, 105);
        assert_eq!(last_progress, late_now);
        assert!(!fixture_live_timed_out(
            false,
            None,
            late_now + Duration::from_secs(5),
            last_progress,
            stall,
        ));

        // Delivered watched paths also count as progress even when cursor matches.
        let path_now = late_now + Duration::from_secs(6);
        assert!(fixture_advance_progress(
            true,
            105,
            &mut cursor,
            path_now,
            &mut last_progress,
        ));
        assert_eq!(cursor, 105);
        assert_eq!(last_progress, path_now);
        assert!(!fixture_live_timed_out(
            false,
            None,
            path_now + Duration::from_secs(5),
            last_progress,
            stall,
        ));

        // After the marker arrives, post_marker_deadline governs rejection even
        // when last_progress is completely current.
        let post_deadline = path_now + Duration::from_secs(5);
        assert!(!fixture_live_timed_out(
            true,
            Some(post_deadline),
            path_now,
            path_now,
            stall,
        ));
        assert!(fixture_live_timed_out(
            true,
            Some(post_deadline),
            post_deadline,
            post_deadline,
            stall,
        ));
    }
}
