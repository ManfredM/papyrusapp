//! DET-PAP-341: native changed-path delivery; never substitute a directory scan.
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

pub(super) const STOPPED: &str = "native change tracking stopped; verify the library before saving";
pub(super) const TIMED_OUT: &str =
    "native change tracking timed out; verify the library before saving";
/// REQ-PAP-346 / DET-PAP-341 (issue #1325): a replay still running after this
/// is shown as its own stage; a shorter one never flashes on screen.
pub(super) const SLOW_REPLAY: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub(super) struct Batch {
    pub paths: BTreeMap<PathBuf, u32>,
    pub cursor: u64,
    pub error: Option<String>,
}
#[derive(Debug)]
pub(super) struct Watch {
    sender: mpsc::Sender<mpsc::SyncSender<Batch>>,
    #[cfg(all(test, target_os = "macos"))]
    activity: std::sync::Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    pub initial_cursor: u64,
}
impl Watch {
    pub fn open(root: &Path, since: Option<u64>) -> io::Result<Self> {
        Self::open_reporting(root, since, &mut || {})
    }

    /// Like [`Watch::open`], calling `slow` once when the history replay is
    /// still running after [`SLOW_REPLAY`] (issue #1325).
    pub fn open_reporting(
        root: &Path,
        since: Option<u64>,
        slow: &mut dyn FnMut(),
    ) -> io::Result<Self> {
        let mut last = None;
        for delay in [0, 50, 250, 750] {
            if delay != 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            match Self::open_once(root, since, slow) {
                Ok(watch) => return Ok(watch),
                Err(error)
                    if error.to_string().starts_with("cannot start native")
                        || error.to_string().starts_with("cannot create native") =>
                {
                    last = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last.expect("native watcher retry records its failure"))
    }

    fn open_once(root: &Path, since: Option<u64>, slow: &mut dyn FnMut()) -> io::Result<Self> {
        let root = root.to_path_buf();
        let (sender, requests) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let activity =
            std::sync::Arc::new((std::sync::Mutex::new(0u64), std::sync::Condvar::new()));
        let signal = std::sync::Arc::clone(&activity);
        std::thread::Builder::new()
            .name("library-changes".into())
            .spawn(move || native::run(root, since, requests, ready, signal))?;
        // REQ-PAP-346 / DET-PAP-341 (issue #1316): replaying the history since
        // `since` takes as long as macOS needs to read its event log, which
        // grows with every change on the volume. Wait for readiness or for the
        // watcher thread to end, never for a fixed total time.
        let initial_cursor = match started.recv_timeout(SLOW_REPLAY) {
            Ok(ready) => ready,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                slow();
                started.recv().map_err(|_| io::Error::other(STOPPED))?
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(io::Error::other(STOPPED)),
        }?;
        Ok(Self {
            sender,
            #[cfg(all(test, target_os = "macos"))]
            activity,
            initial_cursor,
        })
    }
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn wait_activity(&self, seen: &mut u64, timeout: Duration) {
        let (lock, cvar) = &*self.activity;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard != *seen {
            *seen = *guard;
            return;
        }
        let (guard, _) = cvar
            .wait_timeout_while(guard, timeout, |current| *current == *seen)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *seen = *guard;
    }
    pub fn drain(&self) -> io::Result<Batch> {
        #[cfg(test)]
        if let Some(error) = next_test_drain_error() {
            return Err(error);
        }
        let (sender, response) = mpsc::sync_channel(1);
        self.sender
            .send(sender)
            .map_err(|_| io::Error::other(STOPPED))?;
        response
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| io::Error::other(TIMED_OUT))
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use core_foundation::{
        array::CFArray,
        base::TCFType,
        runloop::{kCFRunLoopDefaultMode, CFRunLoop},
        string::CFString,
    };
    use std::ffi::{c_char, c_void, CStr};
    #[repr(C)]
    struct Context {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        description: *const c_void,
    }
    type Stream = *mut c_void;
    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn FSEventStreamCreate(
            allocator: *const c_void,
            callback: unsafe extern "C" fn(
                Stream,
                *mut c_void,
                usize,
                *mut c_void,
                *const u32,
                *const u64,
            ),
            context: *mut Context,
            paths: *const c_void,
            since: u64,
            latency: f64,
            flags: u32,
        ) -> Stream;
        fn FSEventStreamScheduleWithRunLoop(
            stream: Stream,
            runloop: *const c_void,
            mode: *const c_void,
        );
        fn FSEventStreamStart(stream: Stream) -> u8;
        fn FSEventStreamFlushSync(stream: Stream);
        fn FSEventStreamStop(stream: Stream);
        fn FSEventStreamInvalidate(stream: Stream);
        fn FSEventStreamRelease(stream: Stream);
        fn FSEventsGetCurrentEventId() -> u64;
    }
    // REQ-PAP-346 / DET-PAP-341: suppress this process's document and
    // derived-index writes before they consume callback capacity. Child and
    // plugin processes remain external and are still delivered.
    const STREAM_FLAGS: u32 = 0x02 | 0x04 | 0x08 | 0x10;
    const SINCE_NOW: u64 = u64::MAX;
    struct CallbackState {
        batch: Batch,
        signal: std::sync::Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    }
    unsafe extern "C" fn callback(
        _: Stream,
        info: *mut c_void,
        count: usize,
        paths: *mut c_void,
        flags: *const u32,
        ids: *const u64,
    ) {
        // FSEvents owns these arrays during this synchronous callback. All
        // callbacks and access to Batch stay on the one owning thread.
        let state = &mut *(info as *mut CallbackState);
        let batch = &mut state.batch;
        let paths = std::slice::from_raw_parts(paths as *const *const c_char, count);
        let flags = std::slice::from_raw_parts(flags, count);
        let ids = std::slice::from_raw_parts(ids, count);
        for ((path, flags), id) in paths.iter().zip(flags).zip(ids) {
            batch.cursor = batch.cursor.max(*id);
            // MustScanSubDirs / UserDropped / KernelDropped / EventIdsWrapped /
            // RootChanged mean that an exact changed-path set is unavailable.
            if flags & 0x2f != 0 {
                batch.error = Some(super::super::NATIVE_EVENT_HISTORY_REFUSAL.into());
            }
            if flags & 0x10 != 0 {
                continue;
            } // HistoryDone is a control event.
            use std::os::unix::ffi::OsStrExt;
            let path = PathBuf::from(std::ffi::OsStr::from_bytes(
                CStr::from_ptr(*path).to_bytes(),
            ));
            *batch.paths.entry(path).or_default() |= *flags;
        }
        if count > 0 {
            let (lock, cvar) = &*state.signal;
            let mut seq = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *seq = seq.wrapping_add(1);
            cvar.notify_all();
        }
    }
    pub fn run(
        root: PathBuf,
        since: Option<u64>,
        requests: mpsc::Receiver<mpsc::SyncSender<Batch>>,
        ready: mpsc::SyncSender<io::Result<u64>>,
        signal: std::sync::Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    ) {
        unsafe {
            let current = FSEventsGetCurrentEventId();
            if since.is_some_and(|id| id > current) {
                let _ = ready.send(Err(io::Error::other(
                    super::super::NATIVE_EVENT_HISTORY_REFUSAL,
                )));
                return;
            }
            let initial_cursor = since.unwrap_or(current);
            let since_when = since.unwrap_or(SINCE_NOW);
            let mut state = Box::new(CallbackState {
                batch: Batch {
                    cursor: initial_cursor,
                    ..Default::default()
                },
                signal,
            });
            let mut context = Context {
                version: 0,
                info: (&mut *state as *mut CallbackState).cast(),
                retain: std::ptr::null(),
                release: std::ptr::null(),
                description: std::ptr::null(),
            };
            let paths = CFArray::from_CFTypes(&[CFString::new(&root.to_string_lossy())]);
            let stream = FSEventStreamCreate(
                std::ptr::null(),
                callback,
                &mut context,
                paths.as_concrete_TypeRef().cast(),
                since_when,
                0.01,
                STREAM_FLAGS,
            );
            if stream.is_null() {
                let _ = ready.send(Err(io::Error::other(
                    "cannot create native library change stream",
                )));
                return;
            }
            FSEventStreamScheduleWithRunLoop(
                stream,
                CFRunLoop::get_current().as_concrete_TypeRef().cast(),
                kCFRunLoopDefaultMode.cast(),
            );
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                let _ = ready.send(Err(io::Error::other(
                    "cannot start native library change stream",
                )));
                return;
            }
            FSEventStreamFlushSync(stream);
            #[cfg(test)]
            if super::test_startup(&root) {
                FSEventStreamStop(stream);
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                return;
            }
            let _ = ready.send(Ok(initial_cursor));
            loop {
                match requests.try_recv() {
                    Ok(response) => {
                        FSEventStreamFlushSync(stream);
                        let cursor = state.batch.cursor;
                        let result = std::mem::replace(
                            &mut state.batch,
                            Batch {
                                cursor,
                                ..Default::default()
                            },
                        );
                        let _ = response.send(result);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        CFRunLoop::run_in_mode(
                            kCFRunLoopDefaultMode,
                            Duration::from_millis(10),
                            true,
                        );
                    }
                }
            }
            FSEventStreamStop(stream);
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn current_event_id() -> u64 {
        unsafe { FSEventsGetCurrentEventId() }
    }

    #[cfg(test)]
    pub(super) fn stream_flags() -> u32 {
        STREAM_FLAGS
    }
}
#[cfg(not(target_os = "macos"))]
mod native {
    use super::*;
    pub fn run(
        _: PathBuf,
        _: Option<u64>,
        _: mpsc::Receiver<mpsc::SyncSender<Batch>>,
        ready: mpsc::SyncSender<io::Result<u64>>,
        _: std::sync::Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    ) {
        let _ = ready.send(Err(io::Error::other(
            "protected library native change tracking is unavailable on this platform",
        )));
    }

    #[cfg(test)]
    pub(super) fn stream_flags() -> u32 {
        0
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(super) fn current_event_id() -> u64 {
    native::current_event_id()
}

#[cfg(test)]
pub(super) fn stream_flags() -> u32 {
    native::stream_flags()
}

/// UT-PAP-802: per-root startup behaviour after the history replay. `Some`
/// holds the watcher that long before it reports ready; `None` ends the
/// watcher thread without reporting.
#[cfg(test)]
static TEST_STARTUP: std::sync::Mutex<Vec<(PathBuf, Option<Duration>)>> =
    std::sync::Mutex::new(Vec::new());

/// UT-PAP-808: hold the watcher of `root` after its replay (`Some`), or end
/// it once without reporting readiness (`None`).
#[cfg(test)]
pub(super) fn hold_start(root: &Path, hold: Option<Duration>) {
    TEST_STARTUP
        .lock()
        .unwrap()
        .push((root.to_path_buf(), hold));
}

/// Returns true when the watcher must end without reporting readiness.
#[cfg(test)]
fn test_startup(root: &Path) -> bool {
    let startup = TEST_STARTUP
        .lock()
        .unwrap()
        .iter()
        .find(|(watched, _)| watched == root)
        .map(|(_, hold)| *hold);
    match startup {
        Some(Some(hold)) => {
            std::thread::sleep(hold);
            false
        }
        Some(None) => {
            // A failed start happens once, so a retry can succeed (UT-PAP-824).
            TEST_STARTUP
                .lock()
                .unwrap()
                .retain(|(watched, hold)| watched != root || hold.is_some());
            true
        }
        None => false,
    }
}

#[cfg(test)]
thread_local! {
    static TEST_DRAIN_ERROR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// UT-PAP-628 (issue #2459): inject a single `Watch::drain` failure on this
/// thread (e.g. `TIMED_OUT` or `STOPPED`) without waiting 10 seconds.
#[cfg(test)]
pub(super) fn inject_drain_error(message: &str) {
    TEST_DRAIN_ERROR.with(|slot| *slot.borrow_mut() = Some(message.to_string()));
}

#[cfg(test)]
fn next_test_drain_error() -> Option<io::Error> {
    TEST_DRAIN_ERROR.with(|slot| slot.borrow_mut().take().map(io::Error::other))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_802_watcher_readiness_waits_for_history() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-802
        // COUNTEREXAMPLE: a history replay that takes 10.5 s fails with
        // "timed out waiting on channel", as Use iCloud did after copying
        // 3,845 objects (issue #1316).
        let slow = tempfile::tempdir().unwrap();
        let slow_root = std::fs::canonicalize(slow.path()).unwrap();
        let vanished = tempfile::tempdir().unwrap();
        let vanished_root = std::fs::canonicalize(vanished.path()).unwrap();
        TEST_STARTUP.lock().unwrap().extend([
            (slow_root.clone(), Some(Duration::from_millis(10_500))),
            (vanished_root.clone(), None),
        ]);

        let started = std::time::Instant::now();
        let watch = Watch::open(&slow_root, None).expect("a slow replay still starts");
        assert!(started.elapsed() >= Duration::from_millis(10_500));
        assert!(watch.initial_cursor > 0);
        // The started watcher serves its journal; external delivery itself is
        // UT-PAP-628 / IT-PAP-202's fixture, which may start a writer process.
        let batch = watch.drain().expect("the started watcher drains");
        assert_eq!(batch.error, None);
        assert!(batch.cursor >= watch.initial_cursor);

        let error = Watch::open(&vanished_root, None).unwrap_err();
        assert_eq!(error.to_string(), STOPPED);
        assert!(!error.to_string().contains("channel"));
    }

    #[test]
    fn ut_pap_808_slow_catch_up_is_reported_once() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-808
        // COUNTEREXAMPLE: every launch flashes "Catching up" for a 50 ms
        // replay, or a minute-long replay is never named.
        let slow = tempfile::tempdir().unwrap();
        let slow_root = std::fs::canonicalize(slow.path()).unwrap();
        let quick = tempfile::tempdir().unwrap();
        let quick_root = std::fs::canonicalize(quick.path()).unwrap();
        hold_start(&slow_root, Some(Duration::from_millis(1600)));
        hold_start(&quick_root, Some(Duration::from_millis(200)));

        let mut calls = 0;
        let started = std::time::Instant::now();
        Watch::open_reporting(&slow_root, None, &mut || calls += 1).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(1600));
        assert_eq!(calls, 1);

        let mut calls = 0;
        Watch::open_reporting(&quick_root, None, &mut || calls += 1).unwrap();
        assert_eq!(calls, 0);
    }
}
