//! Issue #1309 / #1308 integration: the storage routes through the real
//! router, the recorded request and the library-change exit, with a server
//! restart simulated by preparing a new handle exactly as `bootstrap` does.
use super::choice_tests::*;
use super::tests::ENVIRONMENT;
use super::*;
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Server {
    router: axum::Router,
    token: String,
    handle: std::sync::Arc<ProtectedLibraryHandle>,
    _identities: tempfile::TempDir,
}

/// One server start: library preparation (DET-PAP-364) before the router.
async fn start(cache: &Path, support: &Path) -> Server {
    // A shipping start: no test-only automatic protected library.
    std::env::set_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY", "0");
    start_with(cache, support, None, Vec::new()).await
}

/// `identities_root` places the identities inside the protected cache, as a
/// shipping start does, so their writes are library changes.
async fn start_with(
    cache: &Path,
    support: &Path,
    identities_root: Option<&Path>,
    models: Vec<crate::model_registry::ModelEntry>,
) -> Server {
    let (cache_owned, support_owned) = (cache.to_path_buf(), support.to_path_buf());
    let handle = tokio::task::spawn_blocking(move || {
        ProtectedLibraryHandle::prepare(&cache_owned, &support_owned).unwrap()
    })
    .await
    .unwrap();
    let handle = std::sync::Arc::new(handle);
    let identities_dir = tempfile::tempdir().unwrap();
    let identities = std::sync::Arc::new(
        crate::identities::IdentityRegistry::start(
            identities_root.unwrap_or(identities_dir.path()),
            crate::identities::Transport::Disabled,
        )
        .await
        .unwrap(),
    );
    let token = crate::security::SessionToken::generate();
    let token_text = token.as_str().to_string();
    let state = crate::api::AppState {
        identities,
        document_owner: None,
        conversation_identity: None,
        designs: std::sync::Arc::new(
            crate::designs::DesignCatalog::load(Path::new("designs")).unwrap(),
        ),
        plugins: std::sync::Arc::new(crate::plugins::service::PluginService::open(
            identities_dir.path(),
        )),
        token: std::sync::Arc::new(token),
        models: std::sync::Arc::new(crate::model_registry::ModelRegistry::fixed(models)),
        strict_html: false,
        search: std::sync::Arc::new(crate::local_search::SearchLimits::shipped()),
        canvas_inspect: std::sync::Arc::new(crate::canvas_inspect::CanvasInspectStore::new()),
        document_screenshot: std::sync::Arc::new(
            crate::document_screenshot::DocumentScreenshotStore::new(),
        ),
        loop_continuations: std::sync::Arc::new(
            crate::tool_loop_continuation::LoopContinuationStore::new(),
        ),
        user_questions: std::sync::Arc::new(crate::authoring::questions::UserQuestionStore::new()),
        speech: crate::speech::acquire::shared_state(),
        speech_engine: std::sync::Arc::new(crate::llm::speech::SpeechEngine::native()),
        dictation_tickets: std::sync::Arc::new(crate::security::DictationTickets::new()),
        force_first_open_guide: false,
        first_open_session_done: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        helpers: crate::helpers::HelperOrchestrator::new(),
        protected_library: Some(handle.clone()),
    };
    Server {
        router: crate::api::router(state),
        token: token_text,
        handle,
        _identities: identities_dir,
    }
}

impl Server {
    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (u16, serde_json::Value) {
        call(self.router.clone(), &self.token, method, path, body).await
    }
}

async fn call(
    router: axum::Router,
    token: &str,
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", "127.0.0.1:7407")
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .body(match body {
            Some(body) => Body::from(serde_json::to_vec(&body).unwrap()),
            None => Body::empty(),
        })
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn summary_json(summary: &LibrarySummary) -> serde_json::Value {
    serde_json::to_value(summary).unwrap()
}

#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_pap_307_occupied_destination_choice_and_relaunch_requests() {
    // CONFORMANCE: REQ-PAP-291 / IT-PAP-307; REQ-PAP-293 / IT-PAP-307; REQ-PAP-295 / IT-PAP-307
    // COUNTEREXAMPLE: The incident itself: Use iCloud adopts the September
    // package and moves 3,978 local files into `Library Recovery`; or the
    // server switches libraries under open stores instead of exiting with 75.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let icloud = root.path().join("iCloud/Documents");
    let package = icloud.join(PACKAGE_NAME);
    {
        let _lease = LeaseDuration::set(1);
        foreign_library(
            root.path(),
            "Benchmark Mac",
            &package,
            &[
                ("bench-one", "bench-1", b"<p>benchmark</p>"),
                ("bench-two", "bench-2", b"<p>second identity</p>"),
            ],
        );
    }
    after_expiry();
    let foreign = discovery::shallow_head(&package).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let support = root.path().join("this-mac");
    let cache = support.join("data");
    write_identity(&cache, "mine-a");
    write_identity(&cache, "mine-b");
    write_document(&cache, "mine-a", "local-1", b"<p>my work</p>");
    write_document(&cache, "mine-b", "local-2", b"<p>more work</p>");
    std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path().join("iCloud"));
    let server = start(&cache, &support).await;
    let expected = LibrarySummary {
        library_id: foreign.library_id.clone(),
        generation: foreign.generation.clone(),
        computer: "Benchmark Mac".into(),
        last_change_unix_ms: foreign.created_unix_ms,
        identities: 2,
        documents: 2,
        lease: "expired".into(),
        unrelated: true,
        older: true,
    };
    let (_, status) = server.call("GET", "/api/storage", None).await;
    let mut discovered = summary_json(&expected);
    discovered["state"] = "available".into();
    discovered["declined"] = false.into();
    assert_eq!(status["discovered_library"], discovered);
    assert_eq!(status["one_library_per_apple_id"], true);
    assert_eq!(status["state"], "local");

    // Use iCloud into the occupied container: 409, nothing changes.
    let cache_before = snapshot(&cache);
    let support_before = listing(&support);
    let package_before = snapshot(&package);
    let (code, body) = server.call("POST", "/api/storage/icloud", None).await;
    assert_eq!(code, 409);
    assert_eq!(
        body,
        serde_json::json!({
            "error": "destination_occupied",
            "destination": summary_json(&expected),
            "this_mac": {"identities": 2, "documents": 2},
        })
    );
    assert_eq!(snapshot(&cache), cache_before);
    assert_eq!(listing(&support), support_before);
    assert!(!support.join("Library Recovery").exists());
    assert_eq!(snapshot(&package), package_before);
    // REQ-PAP-290: the refusal does not change the standing offer of the
    // library discovered at startup; Cancel in the page leaves it offered.
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(status["discovered_library"], discovered);

    // Choose folder into a folder that holds a live library: the same 409,
    // and Replace is refused while its lease is live.
    let folder = root.path().join("Shared");
    fs::create_dir_all(&folder).unwrap();
    foreign_library(
        root.path(),
        "Folder Mac",
        &folder.join(PACKAGE_NAME),
        &[("f", "f", b"<p>f</p>")],
    );
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &folder);
    let folder_before = snapshot(&folder);
    let (code, body) = server.call("POST", "/api/storage/change", None).await;
    assert_eq!(code, 409);
    assert_eq!(body["error"], "destination_occupied");
    assert_eq!(body["destination"]["computer"], "Folder Mac");
    assert_eq!(body["destination"]["lease"], "live");
    assert_eq!(
        body["this_mac"],
        serde_json::json!({"identities": 2, "documents": 2})
    );
    let (code, _) = server.call("POST", "/api/storage/replace", None).await;
    assert_eq!(code, 409);
    assert_eq!(snapshot(&folder), folder_before);
    assert_eq!(snapshot(&cache), cache_before);
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path().join("iCloud"));

    // Use: a recorded join request, 202, and the library-change exit.
    let (code, _) = server.call("POST", "/api/storage/icloud", None).await;
    assert_eq!(code, 409);
    let (code, body) = server
        .call(
            "POST",
            "/api/storage/discovered/use",
            Some(serde_json::json!({"source": "icloud", "library_id": "0".repeat(32), "generation": expected.generation})),
        )
        .await;
    assert_eq!(
        code, 409,
        "a choice made for another library is refused: {body}"
    );
    let (code, body) = server
        .call(
            "POST",
            "/api/storage/discovered/use",
            Some(serde_json::json!({"source": "icloud", "library_id": expected.library_id, "generation": expected.generation})),
        )
        .await;
    assert_eq!(
        (code, body),
        (202, serde_json::json!({"relaunching": true}))
    );
    let request: serde_json::Value = read_json(&support.join(discovery::REQUEST_FILE)).unwrap();
    let request_id = request["request_id"].as_str().unwrap().to_string();
    assert_eq!(request_id.len(), 32);
    assert!(request["created_unix_ms"].as_u64().unwrap() > 0);
    assert_eq!(
        request,
        serde_json::json!({
            "schema": 1, "request_id": request_id, "kind": "join",
            "package": package, "library_id": expected.library_id,
            "generation": expected.generation, "reason": "before-using-another-library",
            "created_unix_ms": request["created_unix_ms"],
        })
    );
    assert!(server.handle.relaunching());
    assert!(library_change_exit_requested());
    assert_eq!(LIBRARY_CHANGE_EXIT_STATUS, 75);
    let (code, body) = server
        .call(
            "POST",
            "/api/documents",
            Some(serde_json::json!({"title": "x"})),
        )
        .await;
    assert_eq!(
        (code, body["error"].clone()),
        (409, "library_switching".into())
    );
    let (code, _) = server
        .call("POST", "/api/storage/discovered/use", None)
        .await;
    assert_eq!(code, 409, "a second request while one is pending");
    assert_eq!(snapshot(&cache), cache_before);
    drop(server);

    // Restart: the destination's documents are active; this Mac's library is
    // a listed copy with the exact pre-switch bytes.
    let server = start(&cache, &support).await;
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(status["backend"], "Papyrus iCloud");
    assert_eq!(status["library_id"], expected.library_id);
    assert_eq!(
        status["last_request"],
        serde_json::json!({"request_id": request_id, "kind": "join", "outcome": "succeeded", "error": null})
    );
    assert!(cache
        .join("identities/profiles/bench-one/documents/bench-1/document.html")
        .is_file());
    assert!(!cache.join("identities/profiles/mine-a").exists());
    let copies = status["library_copies"].as_array().unwrap().clone();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0]["reason"], "before-using-another-library");
    assert_eq!(
        (
            copies[0]["identities"].clone(),
            copies[0]["documents"].clone()
        ),
        (2.into(), 2.into())
    );
    let copy_id = copies[0]["id"].as_str().unwrap().to_string();
    assert_eq!(
        snapshot(&copies::root(&support).join(&copy_id).join("data")),
        cache_before
    );
    let (code, _) = server
        .call("POST", "/api/storage/request/dismiss", None)
        .await;
    assert_eq!(code, 200);
    assert!(server
        .call("GET", "/api/storage", None)
        .await
        .1
        .get("last_request")
        .is_none());

    // Restore that copy: 202, exit, and after the restart the exact bytes.
    let package_before = snapshot(&package);
    let joined = content(&cache);
    let (code, body) = server
        .call(
            "POST",
            &format!("/api/storage/copies/{copy_id}/restore"),
            None,
        )
        .await;
    assert_eq!(
        (code, body),
        (202, serde_json::json!({"relaunching": true}))
    );
    drop(server);
    let server = start(&cache, &support).await;
    assert_eq!(snapshot(&cache), cache_before);
    assert_eq!(snapshot(&package), package_before);
    assert!(!support.join(AUTHORITY_FILE).exists());
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(status["state"], "local");
    assert_eq!(status["last_request"]["outcome"], "succeeded");
    let copies = status["library_copies"].as_array().unwrap();
    let kept = copies
        .iter()
        .find(|copy| copy["reason"] == "before-restoring-a-copy")
        .unwrap();
    assert_eq!(
        content(
            &copies::root(&support)
                .join(kept["id"].as_str().unwrap())
                .join("data")
        ),
        joined
    );
    assert!(copies.iter().all(|copy| copy["id"] != copy_id));

    // Replace when the destination lease is expired or this Mac's own: keep
    // the destination as a verified package copy, then publish this library.
    let (code, body) = server.call("POST", "/api/storage/icloud", None).await;
    assert_eq!(code, 409, "{body}");
    let (code, body) = server.call("POST", "/api/storage/replace", None).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["backend"], "Papyrus iCloud");
    assert_ne!(body["library_id"], expected.library_id);
    let authority: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
    assert_eq!(serde_json::json!(authority.library_id), body["library_id"]);
    let replaced = copies::list(&support)
        .into_iter()
        .find(|copy| copy.reason == "before-replacing-a-library")
        .unwrap();
    assert_eq!(
        replaced.library_id.as_deref(),
        Some(expected.library_id.as_str())
    );
    let kept_package = copies::root(&support).join(&replaced.id).join("package");
    assert_eq!(
        verified_head(&kept_package, Some(&expected.library_id), None)
            .unwrap()
            .generation,
        replaced.generation.clone().unwrap()
    );
    let active_library = authority.library_id.clone();
    drop(server);

    // A request naming a damaged copy leaves the previous library active.
    let damaged = copies::root(&support).join("1-damaged");
    fs::create_dir_all(damaged.join("data")).unwrap();
    fs::write(damaged.join("copy.json"), b"{not json").unwrap();
    let mut request = discovery::new_request("restore", "before-restoring-a-copy").unwrap();
    request.copy_id = Some("1-damaged".into());
    discovery::write_request(&support, &request).unwrap();
    let server = start(&cache, &support).await;
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(status["library_id"], active_library);
    assert_eq!(status["last_request"]["outcome"], "failed");
    assert_eq!(status["last_request"]["kind"], "restore");
    assert!(status["last_request"]["error"]
        .as_str()
        .unwrap()
        .contains("no longer exists"));
    drop(server);
    std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_pap_308_two_devices_discover_join_choose_and_hand_over() {
    // CONFORMANCE: REQ-PAP-290 / IT-PAP-308; REQ-PAP-294 / IT-PAP-308
    // COUNTEREXAMPLE: B takes over while its fixture HEAD status is
    // `downloaded` and selects A's older generation, or a fresh B never finds
    // A's library.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("iCloud/Documents").join(PACKAGE_NAME);
    let _lease = LeaseDuration::set(1);
    let (a_support, a_cache) = foreign_library(
        root.path(),
        "Mac A",
        &package,
        &[("a", "doc-a", b"<p>from A</p>")],
    );
    let a_manifest = discovery::shallow_head(&package).unwrap();
    after_expiry();
    std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);

    // A fresh B joins at startup with the source named on the startup surface.
    let b_support = root.path().join("Mac B");
    let b_cache = b_support.join("data");
    write_identity(&b_cache, "fresh");
    startup::WRITTEN.lock().unwrap().clear();
    std::env::set_var("PAPYRUS_STARTUP_ID", "0123456789abcdef0123456789abcdef");
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Mac B");
    let server = start(&b_cache, &b_support).await;
    std::env::remove_var("PAPYRUS_STARTUP_ID");
    let written = startup::WRITTEN.lock().unwrap().clone();
    let joining: Vec<_> = written.iter().filter(|w| w["stage"] == "joining").collect();
    assert!(!joining.is_empty(), "{written:?}");
    for record in &joining {
        assert_eq!(record["source_device"], "Mac A");
        assert_eq!(
            record["source_changed_unix_ms"],
            serde_json::json!(a_manifest.created_unix_ms)
        );
    }
    let counts: Vec<_> = joining
        .iter()
        .filter_map(|w| w["completed"].as_u64())
        .collect();
    assert!(
        counts.windows(2).all(|pair| pair[0] <= pair[1]) && counts.len() >= 2,
        "{counts:?}"
    );
    assert_eq!(content(&b_cache), content(&a_cache));
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(
        status["library_copies"][0]["reason"],
        "before-joining-icloud"
    );
    // A's lease had expired and HEAD is current: B took over automatically.
    assert_eq!(status["writer_device"], "Mac B");
    assert_eq!(status["lease_epoch"], 2);
    assert_eq!(status["read_only"], false);
    drop(server);

    // A B with its own documents stays local and is offered the choice.
    let c_support = root.path().join("Mac C");
    let c_cache = c_support.join("data");
    write_identity(&c_cache, "own");
    write_document(&c_cache, "own", "doc-c", b"<p>from C</p>");
    let c_before = snapshot(&c_cache);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Mac C");
    let server = start(&c_cache, &c_support).await;
    let head = discovery::shallow_head(&package).unwrap();
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(snapshot(&c_cache), c_before);
    assert_eq!(status["state"], "local");
    assert_eq!(
        status["discovered_library"],
        serde_json::json!({
            "library_id": head.library_id, "generation": head.generation,
            "computer": "Mac B", "last_change_unix_ms": head.created_unix_ms,
            "identities": 1, "documents": 1, "lease": "expired",
            "unrelated": true, "older": true, "state": "available", "declined": false,
        })
    );
    assert_eq!(
        status["this_mac"],
        serde_json::json!({"identities": 1, "documents": 1})
    );
    let (code, status) = server
        .call("POST", "/api/storage/discovered/keep", None)
        .await;
    assert_eq!(
        (code, status["discovered_library"]["declined"].clone()),
        (200, true.into())
    );
    let declined = discovery::read_declined(&c_support).unwrap().unwrap();
    assert_eq!(
        (declined.library_id, declined.generation),
        (head.library_id.clone(), head.generation.clone())
    );
    drop(server);
    let server = start(&c_cache, &c_support).await;
    assert_eq!(
        server.call("GET", "/api/storage", None).await.1["discovered_library"]["declined"],
        true
    );
    drop(server);

    // A newer generation is offered again.
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Mac B");
    let b = ProtectedLibrary::prepare_from_environment(&b_cache, &b_support)
        .unwrap()
        .unwrap();
    crate::library_fs::write(
        b_cache.join("identities/profiles/a/documents/doc-a/document.html"),
        b"<p>B edited</p>",
    )
    .unwrap();
    b.commit().unwrap();
    let b_epoch = b.status().lease_epoch;
    drop(b);
    after_expiry();
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Mac C");
    let server = start(&c_cache, &c_support).await;
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(status["discovered_library"]["declined"], false);

    // Use joins after the relaunch, and C's former library is a listed copy.
    let (code, _) = server
        .call("POST", "/api/storage/discovered/use", None)
        .await;
    assert_eq!(code, 202);
    drop(server);
    let server = start(&c_cache, &c_support).await;
    let (_, status) = server.call("GET", "/api/storage", None).await;
    assert_eq!(status["backend"], "Papyrus iCloud");
    assert_eq!(
        fs::read(c_cache.join("identities/profiles/a/documents/doc-a/document.html")).unwrap(),
        b"<p>B edited</p>"
    );
    let kept = &status["library_copies"][0];
    assert_eq!(kept["reason"], "before-using-another-library");
    assert_eq!(
        snapshot(
            &copies::root(&c_support)
                .join(kept["id"].as_str().unwrap())
                .join("data")
        ),
        c_before
    );
    // Alternating with an expired lease: each opening takes over, epoch + 1.
    assert_eq!(status["writer_device"], "Mac C");
    assert_eq!(status["lease_epoch"], serde_json::json!(b_epoch + 1));
    drop(server);
    after_expiry();
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Mac B");
    let b = ProtectedLibrary::prepare_from_environment(&b_cache, &b_support)
        .unwrap()
        .unwrap();
    assert_eq!(b.status().lease_epoch, b_epoch + 2);
    assert_eq!(b.status().writer_device, "Mac B");
    drop(b);
    drop(a_support);
    std::env::remove_var("PAPYRUS_DEVICE_NAME");
    std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
}

#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_pap_309_storage_status_reports_preparation_counts() {
    // CONFORMANCE: REQ-PAP-346 / IT-PAP-309
    // COUNTEREXAMPLE: Every poll during preparation shows `planning`, zero and
    // no total until hashing has finished.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let support = root.path().join("support");
    let cache = support.join("data");
    for first in 0..20 {
        let directory = cache.join(format!("identities/profiles/me/documents/d{first}"));
        fs::create_dir_all(&directory).unwrap();
        for second in 0..100 {
            fs::write(
                directory.join(format!("f{second}.txt")),
                format!("{first}-{second}"),
            )
            .unwrap();
        }
    }
    let package = root.path().join("iCloud").join(PACKAGE_NAME);
    fs::create_dir_all(package.parent().unwrap()).unwrap();
    std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path().join("iCloud"));
    let server = start(&cache, &support).await;

    // The barrier holds the work at each new 250 found, and at the first
    // hashed item, until the test has polled.
    let (held, mut stops) = tokio::sync::mpsc::unbounded_channel::<MoveProgress>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = std::sync::Mutex::new(released);
    let mut last_stop = 0u64;
    let mut hashing_seen = false;
    progress::observe(move |snapshot| {
        let stop = match snapshot.total_objects {
            None => snapshot.completed_objects / 250 > last_stop / 250,
            Some(_)
                if snapshot.phase == "planning"
                    && snapshot.completed_objects == 1
                    && !hashing_seen =>
            {
                hashing_seen = true;
                true
            }
            _ => false,
        };
        if stop {
            if snapshot.total_objects.is_none() {
                last_stop = snapshot.completed_objects;
            }
            held.send(snapshot.clone()).unwrap();
            released.lock().unwrap().recv().unwrap();
        }
    });
    let (router, token) = (server.router.clone(), server.token.clone());
    let mut request =
        tokio::spawn(
            async move { call(router, &token, "POST", "/api/storage/icloud", None).await },
        );
    let mut walk_polls = 0;
    loop {
        let snapshot = tokio::select! {
            snapshot = stops.recv() => snapshot.unwrap(),
            finished = &mut request => panic!("the move finished before the barrier: {finished:?}"),
        };
        let (_, status) = server.call("GET", "/api/storage", None).await;
        let progress = &status["move_progress"];
        assert_eq!(progress["phase"], "planning");
        assert_eq!(
            progress["completed_objects"],
            serde_json::json!(snapshot.completed_objects)
        );
        assert_eq!(
            progress["total_objects"],
            serde_json::json!(snapshot.total_objects)
        );
        match snapshot.total_objects {
            None => walk_polls += 1,
            Some(total) => {
                assert_eq!(total, 2000);
                assert_eq!(progress["completed_objects"], 1);
                release.send(()).unwrap();
                break;
            }
        }
        release.send(()).unwrap();
    }
    assert!(
        walk_polls >= 7,
        "a growing count during the walk: {walk_polls}"
    );
    let (code, body) = request.await.unwrap();
    progress::stop_observing();
    assert_eq!(code, 200, "{body}");
    drop(server);

    // Use iCloud on this Mac's own interrupted initialization of the same
    // library: comparing the 2,000-file cache reports `checking` first.
    fs::remove_file(support.join(AUTHORITY_FILE)).unwrap();
    let recorded = std::sync::Arc::new(Mutex::new(Vec::<MoveProgress>::new()));
    {
        let recorded = recorded.clone();
        progress::observe(move |snapshot| recorded.lock().unwrap().push(snapshot.clone()));
    }
    let manifest = discovery::shallow_head(&package).unwrap();
    retain_local_recovery(&support, &package, &manifest).unwrap();
    let server = start(&cache, &support).await;
    recorded.lock().unwrap().clear();
    let (code, body) = server.call("POST", "/api/storage/icloud", None).await;
    progress::stop_observing();
    assert_eq!(code, 200, "{body}");
    let recorded = recorded.lock().unwrap().clone();
    let checking = recorded
        .iter()
        .position(|s| s.phase == "checking" && s.total_objects == Some(2000))
        .expect("checking with its total");
    assert!(recorded[checking..]
        .iter()
        .any(|s| s.phase == "checking" && s.completed_objects == 2000));
    if let Some(copying) = recorded.iter().position(|s| s.phase == "copying") {
        assert!(checking < copying);
    }
    drop(server);
    std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn it_pap_340_recorded_chat_failure_keeps_library_writable() {
    // CONFORMANCE: REQ-PAP-346 / IT-PAP-340
    // COUNTEREXAMPLE: a chat message sent while the model's provider cannot
    // be reached latches the whole library read-only behind Retry (issue
    // #1575), and Retry then moves the person's message into Library Recovery.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let support = root.path().join("support");
    let cache = support.join("data");
    fs::create_dir_all(&cache).unwrap();
    let package = root.path().join("iCloud").join(PACKAGE_NAME);
    fs::create_dir_all(package.parent().unwrap()).unwrap();
    std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path().join("iCloud"));
    std::env::remove_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY");
    // The owner's case: the provider's model catalogue cannot be reached.
    let unreachable = crate::model_registry::ModelEntry {
        id: "gemini-pro".into(),
        label: "gemini-pro".into(),
        client: None,
        unavailable_reason: Some(
            "gemini model catalogue is unreachable. Check your connection and refresh models."
                .into(),
        ),
        tool_loop: crate::config::ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 3,
            max_stale_reads: 6,
            max_no_progress_writes: 3,
            max_request_chars: 100000,
        },
        file_upload: None,
        provider: "gemini".into(),
        web_search: false,
        blurb: None,
    };
    let server = start_with(&cache, &support, Some(&cache), vec![unreachable]).await;
    std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");

    let (status, created) = server
        .call(
            "POST",
            "/api/documents",
            Some(serde_json::json!({"title": "Briefing"})),
        )
        .await;
    assert!((200..300).contains(&status), "{status} {created}");
    let id = created["id"].as_str().expect("document id").to_string();
    let (_, before) = server.call("GET", "/api/storage", None).await;
    assert_eq!(before["read_only"], false, "{before}");

    // No model is configured, so selection fails after the turn is recorded.
    let (status, failure) = server
        .call(
            "POST",
            &format!("/api/documents/{id}/chat"),
            Some(serde_json::json!({"message": "Take out slide 13"})),
        )
        .await;
    assert_eq!(status, 409, "{failure}");
    assert_eq!(failure["error"], "model_unavailable", "{failure}");

    let (_, after) = server.call("GET", "/api/storage", None).await;
    assert_eq!(after["read_only"], false, "{after}");
    assert_eq!(after["error"], serde_json::Value::Null, "{after}");
    assert_ne!(after["state"], "unavailable", "{after}");
    assert_ne!(after["generation"], before["generation"], "{after}");

    let (status, chat) = server
        .call("GET", &format!("/api/documents/{id}/chat"), None)
        .await;
    assert_eq!(status, 200, "{chat}");
    let turns = chat
        .as_array()
        .or_else(|| chat["turns"].as_array())
        .expect("chat turns")
        .clone();
    assert_eq!(turns.len(), 2, "{chat}");
    assert_eq!(turns[0]["role"], "user");
    assert_eq!(turns[0]["text"], "Take out slide 13");
    assert_eq!(turns[1]["role"], "assistant");
    assert_eq!(turns[1]["notice"], "server_error");

    let (status, second) = server
        .call(
            "POST",
            "/api/documents",
            Some(serde_json::json!({"title": "Next"})),
        )
        .await;
    assert!((200..300).contains(&status), "{status} {second}");

    // Without a recorded outcome the refusal stays: a fresh scope reads
    // false, and recording outside any scope changes nothing.
    crate::api::record_failed_outcome();
    assert!(!crate::api::recorded_failure_in_scope(async {}).await);
    assert!(
        crate::api::recorded_failure_in_scope(async {
            crate::api::record_failed_outcome();
        })
        .await
    );
}
