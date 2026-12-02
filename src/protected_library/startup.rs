//! REQ-PAP-346 / DET-PAP-341: per-launch native progress, outside library truth.
use super::*;
use std::cell::RefCell;
#[derive(Serialize, Clone, PartialEq, Eq)]
struct Progress {
    stage: String,
    completed: Option<usize>,
    total: Option<usize>,
    // Issue #1309 / DET-PAP-285: the source of a library being joined.
    #[serde(skip_serializing_if = "Option::is_none")]
    source_device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_changed_unix_ms: Option<u128>,
}
struct Channel {
    path: PathBuf,
    long_work: bool,
    last: Option<(String, Option<usize>)>,
    source: Option<(String, u128)>,
}
thread_local! { static CHANNEL: RefCell<Option<Channel>> = const { RefCell::new(None) }; }
/// IT-PAP-308: every startup progress record written, in order.
#[cfg(test)]
pub(super) static WRITTEN: Mutex<Vec<serde_json::Value>> = Mutex::new(Vec::new());
pub(super) fn run<T>(
    support: &Path,
    work: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let id = std::env::var("PAPYRUS_STARTUP_ID")
        .ok()
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    if let Some(id) = id {
        CHANNEL.with(|channel| {
            *channel.borrow_mut() = Some(Channel {
                path: support.join(format!(".library-startup-{id}.json")),
                long_work: false,
                last: None,
                source: None,
            })
        });
    }
    report("checking", None, None);
    let result = work();
    report(if result.is_ok() { "ready" } else { "failed" }, None, None);
    CHANNEL.with(|channel| *channel.borrow_mut() = None);
    result
}
pub(super) fn begin() {
    CHANNEL.with(|channel| {
        if let Some(channel) = channel.borrow_mut().as_mut() {
            channel.long_work = true;
        }
    });
    report("converting", None, None);
}
/// Issue #1309 / DET-PAP-364: startup joins the library from `device`, last
/// changed at `changed_unix_ms`; later reports carry that source.
pub(super) fn joining(device: &str, changed_unix_ms: u128) {
    CHANNEL.with(|channel| {
        if let Some(channel) = channel.borrow_mut().as_mut() {
            channel.long_work = true;
            channel.source = Some((device.to_string(), changed_unix_ms));
        }
    });
    report("joining", None, None);
}
/// REQ-PAP-346 / DET-PAP-341 (issue #1325): macOS replays the changes made
/// while the library was not watched. It reports nothing while it reads its
/// change log, so this stage has no count.
pub(super) fn catching_up() {
    CHANNEL.with(|channel| {
        if let Some(channel) = channel.borrow_mut().as_mut() {
            channel.long_work = true;
        }
    });
    report("catching-up", None, None);
}
pub(super) fn repairing() {
    CHANNEL.with(|channel| {
        if let Some(channel) = channel.borrow_mut().as_mut() {
            channel.long_work = true;
        }
    });
    report("repairing", None, None);
}
pub(super) fn report(stage: &str, completed: Option<usize>, total: Option<usize>) {
    CHANNEL.with(|channel| {
        let mut channel = channel.borrow_mut();
        let Some(channel) = channel.as_mut() else {
            return;
        };
        if !channel.long_work && !matches!(stage, "checking" | "ready" | "failed") {
            return;
        }
        let percentage = completed
            .zip(total)
            .filter(|(_, total)| *total > 0)
            .map(|(done, total)| done.saturating_mul(100) / total);
        let key = (stage.to_string(), percentage);
        if channel.last.as_ref() == Some(&key) {
            return;
        }
        let progress = Progress {
            stage: stage.into(),
            completed,
            total,
            source_device: channel.source.as_ref().map(|source| source.0.clone()),
            source_changed_unix_ms: channel.source.as_ref().map(|source| source.1),
        };
        #[cfg(test)]
        if let Ok(value) = serde_json::to_value(&progress) {
            WRITTEN.lock().unwrap().push(value);
        }
        // A failed display channel cannot prevent safe library recovery. The
        // host retains its visible indeterminate waiting state in that case.
        if write_json_atomic(&channel.path, &progress).is_ok() {
            channel.last = Some(key);
        }
    });
}

// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_628_startup_projection_is_launch_scoped_bounded_and_terminal() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: per-object writes grow without bound, old progress is
        // reused for another launch, or a diagnostic/secret enters the surface.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        std::env::set_var("PAPYRUS_STARTUP_ID", id);
        let path = root.path().join(format!(".library-startup-{id}.json"));
        let result: Result<(), String> = run(root.path(), || {
            assert_eq!(
                read_json::<serde_json::Value>(&path).unwrap(),
                serde_json::json!({"stage":"checking","completed":null,"total":null})
            );
            repairing();
            assert_eq!(
                read_json::<serde_json::Value>(&path).unwrap(),
                serde_json::json!({"stage":"repairing","completed":null,"total":null})
            );
            begin();
            report("verifying", Some(500), Some(10_000));
            let bytes = fs::read(&path).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                value,
                serde_json::json!({"stage":"verifying","completed":500,"total":10000})
            );
            for done in 501..600 {
                report("verifying", Some(done), Some(10_000));
            }
            assert_eq!(
                fs::read(&path).unwrap(),
                bytes,
                "same percentage never rewrites progress"
            );
            Err("private diagnostic must not be displayed".into())
        });
        assert!(result.is_err());
        let failed: serde_json::Value = read_json(&path).unwrap();
        assert_eq!(
            failed,
            serde_json::json!({"stage":"failed","completed":null,"total":null})
        );
        run(root.path(), || Ok(())).unwrap();
        assert_eq!(
            read_json::<serde_json::Value>(&path).unwrap(),
            serde_json::json!({"stage":"ready","completed":null,"total":null})
        );
        std::env::set_var("PAPYRUS_STARTUP_ID", "../unsafe");
        run(root.path(), || {
            begin();
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        std::env::remove_var("PAPYRUS_STARTUP_ID");
    }
}
