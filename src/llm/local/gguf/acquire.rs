//! Fetch the llama.cpp GGUF pin into the user's hub cache (REQ-PAP-233).

use std::sync::Arc;
use std::time::Duration;

use super::gguf_pin::{GgufPin, PinnedFile};
use super::LlmError;
use crate::space::{self, SpaceNeed};

/// Remaining time from bytes gained since `baseline` over `elapsed`.
/// None until two seconds have passed and at least one byte has arrived.
pub fn remaining_seconds(done: u64, total: u64, elapsed: Duration, baseline: u64) -> Option<u64> {
    if total == 0 || done <= baseline || elapsed.as_secs() < 2 {
        return None;
    }
    let gained = (done - baseline) as f64;
    let seconds = elapsed.as_secs_f64();
    if seconds < 2.0 || gained < 1.0 {
        return None;
    }
    let speed = gained / seconds;
    if speed < 1.0 {
        return None;
    }
    let left = total.saturating_sub(done) as f64;
    Some((left / speed).ceil() as u64)
}

pub type ProgressFn = Arc<dyn Fn(u64, u64) + Send + Sync>;

pub async fn ensure_resident(pin: &GgufPin) -> Result<(), LlmError> {
    ensure_resident_with(pin, None).await
}

pub async fn ensure_resident_with(
    pin: &GgufPin,
    on_progress: Option<ProgressFn>,
) -> Result<(), LlmError> {
    let hub = crate::speech::hub_cache_dir();
    let endpoint = crate::speech::acquire::endpoint_from_env();
    acquire_into(pin, &hub, &endpoint, on_progress).await
}

/// How often a caller that waits for another download of the same pin checks
/// the lock again, and reports how far that download got (issue #1679).
const LOCK_POLL: Duration = Duration::from_millis(250);

/// Issue #1679 / DET-PAP-216: one writer per pin. Registry preparation and a
/// chat request's `ensure_child` both reach this, and so can a second Papyrus
/// sharing the hub cache. The advisory lock on `<snapshot>/.download.lock` is
/// held per open file, so it excludes all of them; the handle drops, and the
/// lock ends, when this future completes, is cancelled or the process exits.
async fn acquire_into(
    pin: &GgufPin,
    hub: &std::path::Path,
    endpoint: &str,
    on_progress: Option<ProgressFn>,
) -> Result<(), LlmError> {
    if pin.resident_snapshot(hub).is_some() {
        return Ok(());
    }
    let snapshot = pin.snapshot_dir(hub);
    crate::library_fs::create_dir_all(&snapshot).map_err(|error| {
        LlmError::Unavailable(format!(
            "cannot create llama.cpp cache {}: {error}",
            snapshot.display()
        ))
    })?;
    let _download = lock_download(pin, &snapshot, on_progress.as_ref()).await?;
    // The holder we waited for may have finished the whole pin.
    if pin.resident_snapshot(hub).is_some() {
        if let Some(report) = &on_progress {
            report(pin.total_bytes, pin.total_bytes);
        }
        return Ok(());
    }
    space::require(
        &snapshot,
        SpaceNeed {
            needed: pin.total_bytes,
            purpose: "the local writing model",
        },
    )
    .map_err(|error| LlmError::Unavailable(error.to_string()))?;
    let client = crate::http_client::client();
    let mut done = counted_bytes(pin, &snapshot);
    if let Some(report) = &on_progress {
        report(done, pin.total_bytes);
    }
    for file in &pin.files {
        // Everything but this file, as counted before its fetch. The fetch
        // reports this file's own bytes, which restart at zero when a
        // leftover partial is discarded or the server ignores the range.
        let others = done.saturating_sub(counted_file(&snapshot, file));
        fetch_file(&client, endpoint, pin, file, &snapshot, |file_done| {
            let total_done = others.saturating_add(file_done).min(pin.total_bytes);
            if let Some(report) = &on_progress {
                report(total_done, pin.total_bytes);
            }
        })
        .await?;
        done = counted_bytes(pin, &snapshot);
        if let Some(report) = &on_progress {
            report(done, pin.total_bytes);
        }
    }
    pin.resident_snapshot(hub).ok_or_else(|| {
        LlmError::Unavailable(
            "the llama.cpp GGUF download finished but the pin is still not resident".into(),
        )
    })?;
    Ok(())
}

/// Take the pin's download lock, reporting the other download's progress
/// while waiting for it.
async fn lock_download(
    pin: &GgufPin,
    snapshot: &std::path::Path,
    on_progress: Option<&ProgressFn>,
) -> Result<std::fs::File, LlmError> {
    let path = snapshot.join(".download.lock");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| {
            LlmError::Unavailable(format!("cannot open {}: {error}", path.display()))
        })?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                if let Some(report) = on_progress {
                    report(counted_bytes(pin, snapshot), pin.total_bytes);
                }
                tokio::time::sleep(LOCK_POLL).await;
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(LlmError::Unavailable(format!(
                    "cannot lock {}: {error}",
                    path.display()
                )));
            }
        }
    }
}

/// Bytes a download can keep (issue #1679): a final file at its exact pinned
/// length, or a partial shorter than it. A partial at or past the pinned
/// length is discarded or re-verified by `fetch_file`, so it counts nothing.
pub fn counted_bytes(pin: &GgufPin, snapshot: &std::path::Path) -> u64 {
    pin.files
        .iter()
        .map(|file| counted_file(snapshot, file))
        .sum()
}

fn counted_file(snapshot: &std::path::Path, file: &PinnedFile) -> u64 {
    let final_complete = crate::library_fs::metadata(snapshot.join(&file.name))
        .ok()
        .is_some_and(|meta| meta.is_file() && meta.len() == file.bytes);
    if final_complete {
        return file.bytes;
    }
    let partial = partial_len(snapshot, file);
    if partial < file.bytes {
        partial
    } else {
        0
    }
}

fn partial_len(snapshot: &std::path::Path, file: &PinnedFile) -> u64 {
    crate::library_fs::metadata(snapshot.join(format!(".{}.partial", file.name)))
        .ok()
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .unwrap_or(0)
}

async fn fetch_file<F>(
    client: &reqwest::Client,
    endpoint: &str,
    pin: &GgufPin,
    file: &PinnedFile,
    snapshot: &std::path::Path,
    mut on_file_progress: F,
) -> Result<(), LlmError>
where
    F: FnMut(u64),
{
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

    crate::library_fs::create_dir_all(snapshot).map_err(|error| {
        LlmError::Unavailable(format!(
            "cannot create llama.cpp cache {}: {error}",
            snapshot.display()
        ))
    })?;
    let final_path = snapshot.join(&file.name);
    if super::gguf_pin::file_matches(&final_path, file) {
        on_file_progress(file.bytes);
        return Ok(());
    }
    let partial_path = snapshot.join(format!(".{}.partial", file.name));
    if super::gguf_pin::file_matches(&partial_path, file) {
        tokio::fs::rename(&partial_path, &final_path)
            .await
            .map_err(|e| {
                LlmError::Unavailable(format!("cannot finalize {}: {e}", final_path.display()))
            })?;
        on_file_progress(file.bytes);
        return Ok(());
    }
    // Exact-length corrupt partials cannot be resumed. An explicit retry starts fresh.
    if crate::library_fs::metadata(&partial_path).is_ok_and(|m| m.len() >= file.bytes) {
        tokio::fs::remove_file(&partial_path)
            .await
            .map_err(|e| LlmError::Unavailable(format!("cannot replace corrupt partial: {e}")))?;
    }
    let already = crate::library_fs::metadata(&partial_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let url = format!(
        "{}/{}/resolve/{}/{}",
        endpoint.trim_end_matches('/'),
        pin.repo,
        pin.revision,
        file.name
    );
    let mut request = client.get(&url);
    if already > 0 && already < file.bytes {
        request = request.header(reqwest::header::RANGE, format!("bytes={already}-"));
    }
    let response = request
        .send()
        .await
        .map_err(|error| LlmError::Unavailable(format!("cannot fetch {url}: {error}")))?;
    if !response.status().is_success() {
        return Err(LlmError::Unavailable(format!(
            "cannot fetch {url}: server answered {}",
            response.status()
        )));
    }
    let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let mut open = tokio::fs::OpenOptions::new();
    if resumed {
        open.append(true).create(true);
    } else {
        open.write(true).create(true).truncate(true);
    }
    let mut sink = open.open(&partial_path).await.map_err(|error| {
        LlmError::Unavailable(format!("cannot write {}: {error}", partial_path.display()))
    })?;
    let mut written = if resumed { already } else { 0 };
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            LlmError::Unavailable(format!("interrupted fetching {url}: {error}"))
        })?;
        sink.write_all(&chunk).await.map_err(|error| {
            LlmError::Unavailable(format!("cannot write {}: {error}", partial_path.display()))
        })?;
        written = written.saturating_add(chunk.len() as u64);
        on_file_progress(written);
        if written > file.bytes {
            return Err(LlmError::Unavailable(format!(
                "{url} served more than the pinned {} bytes",
                file.bytes
            )));
        }
    }
    if written != file.bytes {
        return Err(LlmError::Unavailable(format!(
            "{url} served {written} bytes, pin requires {}",
            file.bytes
        )));
    }
    sink.flush()
        .await
        .map_err(|e| LlmError::Unavailable(format!("cannot flush model download: {e}")))?;
    drop(sink);
    if !super::gguf_pin::file_matches(&partial_path, file) {
        return Err(LlmError::Unavailable(format!(
            "Integrity verification failed for {}; retry the download",
            file.name
        )));
    }
    tokio::fs::rename(&partial_path, &final_path)
        .await
        .map_err(|error| {
            LlmError::Unavailable(format!("cannot finalize {}: {error}", final_path.display()))
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::gguf_pin::GgufPin;

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-305
    /// COUNTEREXAMPLE: a missing snapshot directory aborts the first-use fetch,
    /// or the download is skipped because a UQFF file already exists elsewhere.
    #[tokio::test]
    async fn fetches_pinned_gguf_from_loopback_publisher() {
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        let pin = GgufPin::parse(
            r#"{
              "schema": 1,
              "repo": "acme/tiny-gguf",
              "revision": "cccccccccccccccccccccccccccccccccccccccc",
              "files": [{"name": "tiny.gguf", "bytes": 4}],
              "total_bytes": 4
            }"#,
        )
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::{Read, Write};
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let body = b"GGUF";
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n");
            let _ = stream.write_all(body);
        });
        std::env::set_var("HF_ENDPOINT", format!("http://{addr}"));
        ensure_resident(&pin).await.expect("loopback fetch");
        assert!(pin.resident_snapshot(hub.path()).is_some());
        std::env::remove_var("HF_ENDPOINT");
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
    }

    /// CONFORMANCE: REQ-PAP-063 / IT-PAP-025
    /// COUNTEREXAMPLE: remaining time is invented before two seconds or any byte gain.
    #[test]
    fn remaining_seconds_needs_measured_speed() {
        assert_eq!(
            remaining_seconds(100, 1000, Duration::from_millis(500), 0),
            None
        );
        assert_eq!(remaining_seconds(0, 1000, Duration::from_secs(10), 0), None);
        assert_eq!(
            remaining_seconds(100, 1000, Duration::from_secs(10), 100),
            None
        );
        assert_eq!(
            remaining_seconds(100, 1000, Duration::from_secs(10), 0),
            Some(90)
        );
    }
    /// CONFORMANCE: REQ-PAP-342 / IT-PAP-251
    /// COUNTEREXAMPLE: exact-length corrupt downloads are promoted, valid completed partials require another network request, or retry cannot recover a poisoned partial.
    #[tokio::test]
    async fn it_pap_251_digest_acquisition_resume_and_retry() {
        use axum::{http::StatusCode, routing::get, Router};
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(b"good")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let pin = GgufPin::parse(&serde_json::json!({"schema":1,"repo":"a/b","revision":"a".repeat(40),"files":[{"name":"model.gguf","bytes":4,"sha256":digest}],"total_bytes":4}).to_string()).unwrap();
        let file = &pin.files[0];
        let dir = tempfile::tempdir().unwrap();
        let partial = dir.path().join(".model.gguf.partial");
        let final_path = dir.path().join("model.gguf");
        crate::library_fs::write(&partial, b"good").unwrap();
        fetch_file(
            &crate::http_client::client(),
            "http://127.0.0.1:1",
            &pin,
            file,
            dir.path(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(crate::library_fs::read(&final_path).unwrap(), b"good");
        assert!(!partial.exists());
        crate::library_fs::remove_file(&final_path).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let good = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let toggle = good.clone();
        let app = Router::new().fallback(get(move |headers: axum::http::HeaderMap| {
            let good = toggle.clone();
            async move {
                if !good.load(std::sync::atomic::Ordering::SeqCst) {
                    return (StatusCode::OK, b"evil".to_vec());
                }
                if let Some(range) = headers.get("range") {
                    assert_eq!(range, "bytes=2-");
                    (StatusCode::PARTIAL_CONTENT, b"od".to_vec())
                } else {
                    (StatusCode::OK, b"good".to_vec())
                }
            }
        }));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let endpoint = format!("http://{addr}");
        let error = fetch_file(
            &crate::http_client::client(),
            &endpoint,
            &pin,
            file,
            dir.path(),
            |_| {},
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Integrity verification failed"));
        assert!(!final_path.exists());
        assert_eq!(crate::library_fs::read(&partial).unwrap(), b"evil");
        crate::library_fs::write(dir.path().join("unrelated.gguf"), b"keep").unwrap();
        good.store(true, std::sync::atomic::Ordering::SeqCst);
        fetch_file(
            &crate::http_client::client(),
            &endpoint,
            &pin,
            file,
            dir.path(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(crate::library_fs::read(&final_path).unwrap(), b"good");
        assert!(!partial.exists());
        assert_eq!(
            crate::library_fs::read(dir.path().join("unrelated.gguf")).unwrap(),
            b"keep"
        );
        crate::library_fs::remove_file(&final_path).unwrap();
        crate::library_fs::write(&partial, b"go").unwrap();
        let mut progress = vec![];
        fetch_file(
            &crate::http_client::client(),
            &endpoint,
            &pin,
            file,
            dir.path(),
            |n| progress.push(n),
        )
        .await
        .unwrap();
        assert_eq!(crate::library_fs::read(&final_path).unwrap(), b"good");
        assert_eq!(progress.last(), Some(&4));
        server.abort();
    }

    fn two_file_pin(first: &[u8], second: &[u8]) -> GgufPin {
        GgufPin::parse(
            &serde_json::json!({
                "schema": 1,
                "repo": "acme/two-gguf",
                "revision": "d".repeat(40),
                "files": [
                    {"name": "first.gguf", "bytes": first.len()},
                    {"name": "second.gguf", "bytes": second.len()}
                ],
                "total_bytes": first.len() + second.len()
            })
            .to_string(),
        )
        .unwrap()
    }

    type Reports = std::sync::Arc<std::sync::Mutex<Vec<(u64, u64)>>>;

    /// Records each report with the bytes the publisher had served when it came.
    fn recorder(served: std::sync::Arc<std::sync::atomic::AtomicU64>) -> (Reports, ProgressFn) {
        let reports: Reports = Default::default();
        let sink = reports.clone();
        let report: ProgressFn = std::sync::Arc::new(move |done, _total| {
            let served = served.load(std::sync::atomic::Ordering::SeqCst);
            sink.lock().unwrap().push((done, served));
        });
        (reports, report)
    }

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-1035
    /// COUNTEREXAMPLE: a chat request and model preparation fetch the same pin
    /// at once, both append to one `.partial`, and it grows past the pinned
    /// length (the 34.7 GB partial of issue #1679).
    #[tokio::test]
    async fn ut_pap_1035_concurrent_acquisition_has_one_writer() {
        use axum::{routing::get, Router};
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
        let pin = GgufPin::parse(
            &serde_json::json!({
                "schema": 1, "repo": "acme/one-gguf", "revision": "e".repeat(40),
                "files": [{"name": "model.gguf", "bytes": 8}], "total_bytes": 8
            })
            .to_string(),
        )
        .unwrap();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let app = {
            let (hits, release) = (hits.clone(), release.clone());
            Router::new().fallback(get(move || {
                let (hits, release) = (hits.clone(), release.clone());
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    release.notified().await;
                    b"GGUFGGUF".to_vec()
                }
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let hub = tempfile::tempdir().unwrap();
        let served = std::sync::Arc::new(AtomicU64::new(0));
        let (first_reports, first) = recorder(served.clone());
        let (second_reports, second) = recorder(served);
        let a = acquire_into(&pin, hub.path(), &endpoint, Some(first));
        let b = acquire_into(&pin, hub.path(), &endpoint, Some(second));
        let observe = async {
            // The holder reports once before its request; the waiter reports on
            // every poll. Wait for the waiter's reports, then check the
            // publisher saw only the holder, then let the response through.
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let a = first_reports.lock().unwrap().len();
                    let b = second_reports.lock().unwrap().len();
                    assert!(hits.load(Ordering::SeqCst) <= 1, "a second writer started");
                    if hits.load(Ordering::SeqCst) == 1 && a.max(b) >= 3 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await; // sleep-ok: polls an observable with a timeout
                }
            })
            .await
            .expect("one request and a waiting caller that reports progress");
            assert_eq!(hits.load(Ordering::SeqCst), 1, "a second writer started");
            release.notify_waiters();
        };
        let (a, b, ()) = tokio::join!(a, b, observe);
        a.expect("first caller");
        b.expect("second caller");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let snapshot = pin.snapshot_dir(hub.path());
        assert_eq!(
            crate::library_fs::read(snapshot.join("model.gguf")).unwrap(),
            b"GGUFGGUF"
        );
        assert!(!snapshot.join(".model.gguf.partial").exists());
        assert!(pin.resident_snapshot(hub.path()).is_some());
        server.abort();
    }

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-1036
    /// COUNTEREXAMPLE: an oversized leftover partial is capped at its file's
    /// size and counted as done, so progress shows the model almost downloaded
    /// while it is fetched from the start (issue #1679).
    #[tokio::test]
    async fn ut_pap_1036_progress_ignores_a_discarded_partial() {
        use axum::{http::StatusCode, routing::get, Router};
        use std::sync::atomic::{AtomicU64, Ordering};
        let pin = two_file_pin(b"AAAA", b"BBBBBB");
        let snapshot_root = tempfile::tempdir().unwrap();
        let snap = snapshot_root.path();
        let (first, second) = (&pin.files[0], &pin.files[1]);
        crate::library_fs::write(snap.join("first.gguf"), b"AAAA").unwrap();
        assert_eq!(counted_bytes(&pin, snap), 4, "final file at its length");
        crate::library_fs::write(snap.join(".second.gguf.partial"), b"BBB").unwrap();
        assert_eq!(counted_bytes(&pin, snap), 7, "shorter partial counts");
        crate::library_fs::write(snap.join(".second.gguf.partial"), b"BBBBBB").unwrap();
        assert_eq!(counted_bytes(&pin, snap), 4, "exact-length partial");
        crate::library_fs::write(snap.join(".second.gguf.partial"), b"BBBBBBBBBBBB").unwrap();
        assert_eq!(counted_bytes(&pin, snap), 4, "oversized partial");
        crate::library_fs::write(snap.join("first.gguf"), b"AAAAAA").unwrap();
        assert_eq!(counted_file(snap, first), 0, "final file past its length");
        assert_eq!(counted_file(snap, second), 0);

        // The publisher counts what it served before it answers; it ignores
        // any range and always sends the whole second file with 200 OK.
        let served = std::sync::Arc::new(AtomicU64::new(0));
        let app = {
            let served = served.clone();
            Router::new().fallback(get(move || {
                let served = served.clone();
                async move {
                    served.fetch_add(6, Ordering::SeqCst);
                    (StatusCode::OK, b"BBBBBB".to_vec())
                }
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        // An oversized partial beside a complete first file.
        let hub = tempfile::tempdir().unwrap();
        let snapshot = pin.snapshot_dir(hub.path());
        crate::library_fs::create_dir_all(&snapshot).unwrap();
        crate::library_fs::write(snapshot.join("first.gguf"), b"AAAA").unwrap();
        crate::library_fs::write(snapshot.join(".second.gguf.partial"), b"BBBBBBBBBBBB").unwrap();
        let (reports, report) = recorder(served.clone());
        acquire_into(&pin, hub.path(), &endpoint, Some(report))
            .await
            .expect("oversized partial is replaced");
        let reports = reports.lock().unwrap().clone();
        assert!(!reports.is_empty());
        for &(done, served) in &reports {
            assert!(
                done <= 4 + served,
                "reported {done} with {served} served: {reports:?}"
            );
        }
        assert!(reports.windows(2).all(|w| w[0].0 <= w[1].0), "{reports:?}");
        assert_eq!(reports.last().unwrap().0, 10);
        assert_eq!(
            crate::library_fs::read(snapshot.join("second.gguf")).unwrap(),
            b"BBBBBB"
        );

        // A shorter partial the server does not resume: the file restarts at 0.
        crate::library_fs::remove_file(snapshot.join("second.gguf")).unwrap();
        crate::library_fs::write(snapshot.join(".second.gguf.partial"), b"BBB").unwrap();
        served.store(0, Ordering::SeqCst);
        let (reports, report) = recorder(served.clone());
        acquire_into(&pin, hub.path(), &endpoint, Some(report))
            .await
            .expect("a 200 restart completes");
        let reports = reports.lock().unwrap().clone();
        // Before the request the resumable partial honestly counts; once the
        // publisher answers from byte 0, only what it served counts.
        assert_eq!(reports[0], (7, 0), "the resumable partial counts at first");
        let after: Vec<_> = reports.iter().filter(|(_, served)| *served > 0).collect();
        assert!(!after.is_empty(), "{reports:?}");
        for &&(done, served) in &after {
            assert_eq!(done, 4 + served, "after the restart: {reports:?}");
        }
        assert_eq!(reports.last().unwrap().0, 10);
        server.abort();
    }
}
