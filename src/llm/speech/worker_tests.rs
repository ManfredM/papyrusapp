use super::*;

fn fixture(mode: &str, root: &std::path::Path) -> Spec {
    Spec {
        quarantine: Arc::new(std::sync::Mutex::new(Vec::new())),
        program: Program {
            executable: "python3".into(),
            args: vec![
                std::path::Path::new("tests/fixtures/speech-worker.py")
                    .canonicalize()
                    .unwrap()
                    .display()
                    .to_string(),
                mode.into(),
                root.display().to_string(),
            ],
        },
        serving: ServingModel {
            repo: "synthetic".into(),
            revision: "test-revision".into(),
            snapshot: root.into(),
        },
        profile: SpeechProfile::Accurate,
        deadlines: Deadlines {
            operation: if std::env::var_os("PAPYRUS_WORKER_NO_DEADLINE").is_some() {
                Duration::from_secs(60)
            } else {
                Duration::from_millis(150)
            },
            listening: Duration::from_secs(2),
            load: Duration::from_secs(2),
            kill: Duration::from_secs(1),
            retry: Duration::from_millis(20),
            // Issue #1712: a busy Windows runner can take longer than 500 ms to
            // start a process; no test here relies on the handshake deadline.
            handshake: Duration::from_secs(3),
        },
    }
}
fn pid(root: &std::path::Path, index: usize) -> u32 {
    let value: serde_json::Value = serde_json::from_slice(
        &crate::library_fs::read(root.join(format!("worker-{index}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(value["provider_env"], serde_json::json!([]));
    value["pid"].as_u64().unwrap() as u32
}
#[cfg(unix)]
fn gone(pid: u32) -> bool {
    // Signal zero only inspects this fixture's recorded child PID.
    unsafe {
        libc::kill(pid as i32, 0) == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}
async fn bounded<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("supervision must remain bounded")
}
use std::future::Future;

// Unix-only: this test checks process exit with a Unix-only helper
// (issue #1169 ports it).
#[cfg(unix)]
#[tokio::test]
async fn ut_pap_196_worker_stall_crash_and_protocol_failure_recover() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-196
    // COUNTEREXAMPLE: a feed blocks forever, its failed worker survives,
    // readiness lies during reload, or the next session receives stale text.
    for mode in [
        "open",
        "feed",
        "finish",
        "crash",
        "error",
        "wrong",
        "truncated",
        "oversized",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let model = bounded(WorkerModel::create(fixture(mode, dir.path())))
            .await
            .unwrap();
        assert!(model.is_ready(), "{mode}");
        let old_pid = pid(dir.path(), 1);
        if mode == "open" {
            let retry_model = Arc::clone(&model);
            let opening = tokio::spawn(async move { retry_model.open_stream().await });
            bounded(async {
                while !dir.path().join("worker-2.json").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
            assert!(
                !opening.is_finished(),
                "Open failure retains the live request"
            );
            assert!(
                gone(old_pid),
                "{mode}: failure returned before old worker was reaped"
            );
            assert!(!model.is_ready(), "{mode}: reloading is not ready");
            crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
            let mut next = bounded(async { opening.await.unwrap() }).await.unwrap();
            assert!(model.is_ready());
            assert_ne!(pid(dir.path(), 2), old_pid);
            assert_eq!(
                bounded(next.feed(vec![0.5; 3])).await.unwrap(),
                vec!["heard 3 samples"]
            );
            assert_eq!(bounded(next.finish()).await.unwrap(), " final tail");
            drop(next);
            drop(model);
            bounded(async {
                while !gone(pid(dir.path(), 2)) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
            continue;
        } else {
            let mut stream = bounded(model.open_stream()).await.unwrap();
            if mode == "finish" {
                assert!(bounded(stream.finish()).await.is_err());
            } else {
                assert!(bounded(stream.feed(vec![0.25; 3])).await.is_err(), "{mode}");
            }
            drop(stream);
        }
        #[cfg(unix)]
        assert!(
            gone(old_pid),
            "{mode}: failure returned before old worker was reaped"
        );
        assert!(!model.is_ready(), "{mode}: reloading is not ready");
        crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
        let mut next = bounded(model.open_stream()).await.unwrap();
        assert!(model.is_ready());
        assert_ne!(pid(dir.path(), 2), old_pid);
        assert_eq!(
            bounded(next.feed(vec![0.5; 3])).await.unwrap(),
            vec!["heard 3 samples"]
        );
        assert_eq!(bounded(next.finish()).await.unwrap(), " final tail");
        assert!(next.feed(vec![0.5]).await.is_err());
        assert!(next.finish().await.is_err());
        drop(next);
        // Normal finish reuses the healthy resident, with a new session ID.
        let mut again = bounded(model.open_stream()).await.unwrap();
        assert_eq!(
            again.feed(vec![0.5; 2]).await.unwrap(),
            vec!["heard 2 samples"]
        );
        again.finish().await.unwrap();
        drop(again);
        drop(model);
        #[cfg(unix)]
        bounded(async {
            while !gone(pid(dir.path(), 2)) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ut_pap_492_pending_open_survives_transient_replacement_failure() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-492
    // COUNTEREXAMPLE: a transient replacement-load failure answers the one
    // pending Open, so automatic recovery later becomes ready after the
    // retained browser Start has already been consumed and returned idle.
    let dir = tempfile::tempdir().unwrap();
    let mut spec = fixture("replacement_retry", dir.path());
    spec.deadlines.retry = Duration::from_millis(20);
    let model = bounded(WorkerModel::create(spec)).await.unwrap();
    let mut first = bounded(model.open_stream()).await.unwrap();
    let old_pid = pid(dir.path(), 1);
    unsafe { libc::kill(old_pid as i32, libc::SIGKILL) };
    assert!(bounded(first.finish()).await.is_err());

    // Queue the retained Start before dropping the failed stream, matching the
    // browser route after admission release while the supervisor replaces the
    // dead worker. The first replacement fails before this call is received;
    // the second fails while it owns this pending Open.
    let retry_model = Arc::clone(&model);
    let retry = tokio::spawn(async move { retry_model.open_stream().await });
    tokio::task::yield_now().await;
    drop(first);
    bounded(async {
        while !dir.path().join("worker-3.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        !retry.is_finished(),
        "Open waits while replacement is loading"
    );
    crate::library_fs::write(dir.path().join("allow_second_failure"), "allow").unwrap();
    bounded(async {
        while !dir.path().join("worker-5.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!model.is_ready());
    assert!(model.failure().is_some());
    for generation in 1..5 {
        assert!(gone(pid(dir.path(), generation)));
    }
    assert!(
        !retry.is_finished(),
        "transient replacement failure must not consume the pending Open"
    );

    crate::library_fs::write(dir.path().join("replacement_ready"), "allow").unwrap();
    let mut next = bounded(async { retry.await.unwrap() }).await.unwrap();
    assert!(model.is_ready());
    assert_eq!(model.failure(), None);
    assert_ne!(pid(dir.path(), 5), old_pid);
    assert_eq!(
        next.feed(vec![0.5; 4]).await.unwrap(),
        vec!["heard 4 samples"]
    );
    assert_eq!(next.finish().await.unwrap(), " final tail");
    drop(next);
    drop(model);

    // Cancellation closes the pending reply. A later successful warm-up may
    // restore readiness, but it must not apply the canceled Open to that new
    // generation; the next explicit Open is the one that becomes active.
    let cancel_dir = tempfile::tempdir().unwrap();
    let mut cancel_spec = fixture("replacement_retry", cancel_dir.path());
    cancel_spec.deadlines.retry = Duration::from_millis(20);
    let cancel_model = bounded(WorkerModel::create(cancel_spec)).await.unwrap();
    let mut canceled_first = bounded(cancel_model.open_stream()).await.unwrap();
    let canceled_old_pid = pid(cancel_dir.path(), 1);
    unsafe { libc::kill(canceled_old_pid as i32, libc::SIGKILL) };
    assert!(bounded(canceled_first.finish()).await.is_err());
    let retry_model = Arc::clone(&cancel_model);
    let canceled_retry = tokio::spawn(async move { retry_model.open_stream().await });
    tokio::task::yield_now().await;
    drop(canceled_first);
    bounded(async {
        while !cancel_dir.path().join("worker-3.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    crate::library_fs::write(cancel_dir.path().join("allow_second_failure"), "allow").unwrap();
    bounded(async {
        while !cancel_dir.path().join("worker-5.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    canceled_retry.abort();
    assert!(matches!(canceled_retry.await, Err(error) if error.is_cancelled()));
    crate::library_fs::write(cancel_dir.path().join("replacement_ready"), "allow").unwrap();
    bounded(async {
        while !cancel_model.is_ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    for generation in 1..5 {
        assert!(gone(pid(cancel_dir.path(), generation)));
    }
    let mut fresh = bounded(cancel_model.open_stream()).await.unwrap();
    assert_eq!(
        fresh.feed(vec![0.5; 2]).await.unwrap(),
        vec!["heard 2 samples"]
    );
    fresh.finish().await.unwrap();
    drop(fresh);
    drop(cancel_model);
}

#[cfg(unix)]
#[tokio::test]
async fn ut_pap_494_pending_open_survives_every_pre_open_failure_branch() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-494
    // COUNTEREXAMPLE: active-generation replacement load or the replacement's
    // Open exchange answers the retained Start with a transient error, leaving
    // the browser idle while a later automatic warm-up becomes ready.
    for mode in ["active_open_retry", "open_exchange_retry"] {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = fixture(mode, dir.path());
        spec.deadlines.retry = Duration::from_millis(20);
        let model = bounded(WorkerModel::create(spec)).await.unwrap();
        let first = bounded(model.open_stream()).await.unwrap();
        let first_pid = pid(dir.path(), 1);

        // This direct model call exercises the supervisor boundary below the
        // SpeechEngine's healthy-session semaphore. It represents the retained
        // route Open after the failed generation has released admission.
        let retry_model = Arc::clone(&model);
        let retry = tokio::spawn(async move { retry_model.open_stream().await });
        bounded(async {
            while !dir.path().join("worker-3.json").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(
            !retry.is_finished(),
            "{mode}: transient failure consumed Open"
        );
        assert!(
            !model.is_ready(),
            "{mode}: blocked replacement cannot be ready"
        );
        assert!(gone(first_pid), "{mode}: predecessor still executes");
        assert!(
            gone(pid(dir.path(), 2)),
            "{mode}: failed replacement still executes"
        );

        let failed_ledger = dir.path().join("requests-2.jsonl");
        if failed_ledger.exists() {
            let operations: Vec<_> = crate::library_fs::read_to_string(failed_ledger)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["op"].clone())
                .collect();
            assert_eq!(operations, vec![serde_json::json!("open")]);
        }

        crate::library_fs::write(dir.path().join("replacement_ready"), "allow").unwrap();
        let mut recovered = bounded(async { retry.await.unwrap() }).await.unwrap();
        assert!(model.is_ready(), "{mode}: recovered generation is ready");
        assert_ne!(pid(dir.path(), 3), first_pid);
        assert_eq!(
            bounded(recovered.feed(vec![0.5; 4])).await.unwrap(),
            vec!["heard 4 samples"]
        );
        assert_eq!(bounded(recovered.finish()).await.unwrap(), " final tail");

        let replacement_requests =
            crate::library_fs::read_to_string(dir.path().join("requests-3.jsonl")).unwrap();
        let operations: Vec<_> = replacement_requests
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["op"].clone())
            .collect();
        assert_eq!(
            operations,
            vec![
                serde_json::json!("open"),
                serde_json::json!("feed"),
                serde_json::json!("finish")
            ],
            "{mode}: only the retained Open, then new-session work, reaches the replacement"
        );
        drop(first);
        drop(recovered);
        drop(model);
    }

    // Cancellation after an Open-exchange failure may allow idle warm-up, but
    // it cannot apply the canceled Open to that later healthy generation.
    let dir = tempfile::tempdir().unwrap();
    let mut spec = fixture("open_exchange_retry", dir.path());
    spec.deadlines.retry = Duration::from_millis(20);
    let model = bounded(WorkerModel::create(spec)).await.unwrap();
    let first = bounded(model.open_stream()).await.unwrap();
    let retry_model = Arc::clone(&model);
    let canceled = tokio::spawn(async move { retry_model.open_stream().await });
    bounded(async {
        while !dir.path().join("worker-3.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!canceled.is_finished());
    canceled.abort();
    assert!(matches!(canceled.await, Err(error) if error.is_cancelled()));
    crate::library_fs::write(dir.path().join("replacement_ready"), "allow").unwrap();
    bounded(async {
        while !model.is_ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!dir.path().join("requests-3.jsonl").exists());
    let mut fresh = bounded(model.open_stream()).await.unwrap();
    assert_eq!(
        bounded(fresh.feed(vec![0.5; 2])).await.unwrap(),
        vec!["heard 2 samples"]
    );
    fresh.finish().await.unwrap();
    drop(first);
    drop(fresh);
    drop(model);
}

#[tokio::test]
async fn ut_pap_196_worker_startup_failure_is_reaped_and_retry_loads() {
    // CONFORMANCE: REQ-PAP-170 / UT-PAP-196
    // COUNTEREXAMPLE: unauthenticated or stalled loading workers leak across
    // loader retries, or the parent treats an authentication failure as ready.
    for mode in ["startup", "auth", "load"] {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = fixture(mode, dir.path());
        spec.deadlines.load = Duration::from_millis(150);
        assert!(
            bounded(WorkerModel::create(spec.clone())).await.is_err(),
            "{mode}"
        );
        #[cfg(unix)]
        assert!(
            gone(pid(dir.path(), 1)),
            "{mode}: loader failure leaked its worker"
        );
        crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
        let model = bounded(WorkerModel::create(spec)).await.unwrap();
        let mut stream = bounded(model.open_stream()).await.unwrap();
        assert_eq!(
            stream.feed(vec![0.5]).await.unwrap(),
            vec!["heard 1 samples"]
        );
        stream.finish().await.unwrap();
        drop(stream);
        drop(model);
    }
}

#[tokio::test]
async fn ut_pap_196_abandonment_and_canceled_reply_do_not_poison_new_generation() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-196
    // COUNTEREXAMPLE: dropping an unfinished stream reuses unknown model state,
    // or an old stream's Drop kills the replacement after a pending failure.
    let dir = tempfile::tempdir().unwrap();
    let model = bounded(WorkerModel::create(fixture("feed", dir.path())))
        .await
        .unwrap();
    let mut old = bounded(model.open_stream()).await.unwrap();
    assert!(bounded(old.feed(vec![0.5])).await.is_err());
    crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
    let mut next = bounded(model.open_stream()).await.unwrap();
    drop(old);
    assert_eq!(next.feed(vec![0.5]).await.unwrap(), vec!["heard 1 samples"]);
    let previous = pid(dir.path(), 2);
    drop(next);
    let mut third = bounded(model.open_stream()).await.unwrap();
    #[cfg(unix)]
    assert!(gone(previous));
    assert_ne!(previous, pid(dir.path(), 3));
    assert_eq!(
        third.feed(vec![0.5; 2]).await.unwrap(),
        vec!["heard 2 samples"]
    );
    third.finish().await.unwrap();
    drop(third);
    drop(model);
}

#[tokio::test]
async fn ut_pap_196_worker_framing_refuses_all_invalid_length_and_json_shapes() {
    // CONFORMANCE: REQ-PAP-165 / UT-PAP-196
    // COUNTEREXAMPLE: an oversized length allocates arbitrary memory, a short
    // frame waits past EOF, or unknown protocol fields reach the native worker.
    for bytes in [
        vec![0, 0, 0, 0],
        vec![0, 16, 0, 1],
        vec![0, 0, 0, 4, b'{'],
        vec![0, 0, 0, 2, b'[', b']'],
    ] {
        assert!(read_frame::<_, Reply>(&mut bytes.as_slice()).await.is_err());
    }
    let reply = Reply::Text {
        session: 7,
        texts: vec!["kept".into()],
        waiting: String::new(),
        steps: Default::default(),
    };
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &reply).await.unwrap();
    assert_eq!(
        read_frame::<_, Reply>(&mut bytes.as_slice()).await.unwrap(),
        reply
    );
    assert!(
        serde_json::from_str::<Request>(r#"{"op":"open","session":1,"unknown":true}"#).is_err()
    );
    assert!(serde_json::from_str::<Reply>(r#"{"kind":"ready","unknown":true}"#).is_err());
}

#[test]
fn ut_pap_196_worker_protocol_validates_every_operation_and_response_variant() {
    // CONFORMANCE: REQ-PAP-165 / UT-PAP-196
    // COUNTEREXAMPLE: wrong-session/empty/nonfinite/oversized audio reaches the
    // child model, or a reply for another operation/session is accepted as success.
    assert_eq!(Deadlines::default().operation, Duration::from_secs(4));
    assert_eq!(Deadlines::default().load, Duration::from_secs(120));
    assert_eq!(Deadlines::default().kill, Duration::from_secs(2));
    assert_eq!(Deadlines::default().retry, Duration::from_secs(5));
    for active in [None, Some(1), Some(2)] {
        for session in [0, 1, 2] {
            assert_eq!(
                Request::Open {
                    session,
                    listening_model: None,
                    listening_style: Default::default(),
                }
                .valid(active),
                session != 0 && active.is_none()
            );
            assert_eq!(
                Request::Finish { session }.valid(active),
                active == Some(session)
            );
            for (pcm, legal) in [
                (vec![], false),
                (vec![0.0], true),
                (vec![0.0; 16000], true),
                (vec![0.0; 16001], false),
                (vec![f32::NAN], false),
                (vec![f32::INFINITY], false),
            ] {
                assert_eq!(
                    Request::Feed { session, pcm }.valid(active),
                    legal && active == Some(session)
                );
            }
        }
    }
    let requests = [
        Request::Open {
            session: 1,
            listening_model: None,
            listening_style: Default::default(),
        },
        Request::Feed {
            session: 1,
            pcm: vec![0.5],
        },
        Request::Finish { session: 1 },
    ];
    for (index, request) in requests.iter().enumerate() {
        for session in [1, 2] {
            for (kind, reply) in [
                Reply::Opened { session },
                Reply::Text {
                    session,
                    texts: vec![],
                    waiting: String::new(),
                    steps: Default::default(),
                },
                Reply::Finished {
                    session,
                    text: String::new(),
                },
                Reply::Ready {},
                Reply::Error {
                    message: "failed".into(),
                },
            ]
            .iter()
            .enumerate()
            {
                assert_eq!(reply.answers(request), kind == index && session == 1);
            }
        }
    }
}

#[tokio::test]
async fn ut_pap_196_canceled_native_replies_are_retired_before_another_session() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-196
    // COUNTEREXAMPLE: a dropped request future leaves an active child session
    // behind, or a canceled queued Open records later after reload.
    for mode in ["open", "feed", "finish"] {
        let dir = tempfile::tempdir().unwrap();
        let model = bounded(WorkerModel::create(fixture(mode, dir.path())))
            .await
            .unwrap();
        if mode == "open" {
            assert!(
                tokio::time::timeout(Duration::from_millis(20), model.open_stream())
                    .await
                    .is_err()
            );
        } else {
            let mut stream = model.open_stream().await.unwrap();
            if mode == "feed" {
                assert!(
                    tokio::time::timeout(Duration::from_millis(20), stream.feed(vec![0.5]))
                        .await
                        .is_err()
                );
            } else {
                assert!(
                    tokio::time::timeout(Duration::from_millis(20), stream.finish())
                        .await
                        .is_err()
                );
            }
            drop(stream);
        }
        crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
        let mut next = bounded(model.open_stream()).await.unwrap();
        #[cfg(unix)]
        assert!(gone(pid(dir.path(), 1)));
        assert_eq!(next.feed(vec![0.5]).await.unwrap(), vec!["heard 1 samples"]);
        next.finish().await.unwrap();
        drop(next);
        drop(model);
    }
}

#[tokio::test]
async fn ut_pap_196_failed_reload_is_unavailable_then_clears_its_fact() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-196
    // COUNTEREXAMPLE: failed reload lies about readiness or a failure fact
    // survives a successful automatic replacement.
    let dir = tempfile::tempdir().unwrap();
    let mut spec = fixture("reload_error", dir.path());
    spec.deadlines.retry = Duration::from_millis(200);
    let model = bounded(WorkerModel::create(spec)).await.unwrap();
    let mut stream = model.open_stream().await.unwrap();
    assert!(stream.feed(vec![0.5]).await.is_err());
    crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
    bounded(async {
        while model.failure().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!model.is_ready());
    assert_eq!(
        model.failure().as_deref(),
        Some("the local speech model could not be loaded")
    );
    // No new request is queued: automatic recovery must honor its backoff,
    // then retry on its own without a Start press or a busy polling client.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(!dir.path().join("worker-3.json").exists());
    bounded(async {
        while !dir.path().join("worker-3.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!model.is_ready());
    assert!(model.failure().is_some());
    crate::library_fs::write(dir.path().join("third_reload"), "allow").unwrap();
    let mut next = bounded(model.open_stream()).await.unwrap();
    assert!(model.is_ready());
    assert_eq!(model.failure(), None);
    #[cfg(unix)]
    assert!(gone(pid(dir.path(), 2)));
    assert_eq!(next.feed(vec![0.5]).await.unwrap(), vec!["heard 1 samples"]);
    next.finish().await.unwrap();
    drop(next);
    drop(stream);
    drop(model);
}

#[tokio::test]
async fn ut_pap_196_unconfirmed_retirement_prevents_a_second_worker() {
    // CONFORMANCE: REQ-PAP-170 / UT-PAP-196
    // COUNTEREXAMPLE: loader retry spawns another native worker while a
    // quarantined child has not yet been confirmed dead.
    let dir = tempfile::tempdir().unwrap();
    let spec = fixture("healthy", dir.path());
    let child = Command::new("python3")
        .args(["-c", "import time; time.sleep(60)"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let old_pid = child.id().unwrap();
    spec.quarantine.lock().unwrap().push(child);
    assert!(bounded(WorkerModel::create(spec.clone())).await.is_err());
    assert!(
        !dir.path().join("worker-1.json").exists(),
        "no replacement was launched"
    );
    bounded(async {
        loop {
            if spec.quarantine.lock().unwrap()[0]
                .try_wait()
                .unwrap()
                .is_some()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    #[cfg(unix)]
    assert!(gone(old_pid));
    let model = bounded(WorkerModel::create(spec)).await.unwrap();
    assert!(model.is_ready());
    drop(model);
}

#[tokio::test]
async fn ut_pap_196_replacement_preserves_every_load_configuration_field() {
    // CONFORMANCE: REQ-PAP-170 / UT-PAP-196
    // COUNTEREXAMPLE: retry silently changes the approved snapshot, revision,
    // or precision, or inherited provider credentials reach the speech worker.
    for profile in [SpeechProfile::Accurate, SpeechProfile::Efficient] {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = fixture("feed", dir.path());
        spec.profile = profile;
        spec.serving.revision = "sentinel-reviewed-revision".into();
        let model = bounded(WorkerModel::create(spec.clone())).await.unwrap();
        assert_eq!(model.revision(), "sentinel-reviewed-revision");
        let mut stream = model.open_stream().await.unwrap();
        assert!(bounded(stream.feed(vec![0.5])).await.is_err());
        drop(stream);
        crate::library_fs::write(dir.path().join("reload"), "allow").unwrap();
        let mut next = bounded(model.open_stream()).await.unwrap();
        for generation in [1, 2] {
            let init: serde_json::Value = serde_json::from_slice(
                &crate::library_fs::read(dir.path().join(format!("init-{generation}.json")))
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                init["snapshot"],
                spec.serving.snapshot.display().to_string()
            );
            assert_eq!(init["revision"], "sentinel-reviewed-revision");
            assert_eq!(init["efficient"], profile == SpeechProfile::Efficient);
            let _ = pid(dir.path(), generation); // Also asserts credential names absent.
        }
        assert_eq!(next.feed(vec![0.5]).await.unwrap(), vec!["heard 1 samples"]);
        next.finish().await.unwrap();
        drop(next);
        drop(model);
    }
}

#[test]
fn ut_pap_635_listening_open_keeps_plain_wire_compatibility() {
    // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
    // COUNTEREXAMPLE: ordinary opening acquires a speaker model, or listening loses its pinned path in transport.
    let ordinary: Request = serde_json::from_str(r#"{"op":"open","session":7}"#).unwrap();
    assert!(matches!(
        &ordinary,
        Request::Open {
            listening_model: None,
            ..
        }
    ));
    assert_eq!(
        serde_json::to_value(&ordinary).unwrap(),
        serde_json::json!({"op":"open","session":7})
    );
    let path = PathBuf::from("/local/pinned/model.gguf");
    let listening = Request::Open {
        session: 7,
        listening_model: Some(path.clone()),
        listening_style: Default::default(),
    };
    let encoded = serde_json::to_value(&listening).unwrap();
    assert_eq!(
        encoded,
        serde_json::json!({"op":"open","session":7,"listening_model":"/local/pinned/model.gguf"})
    );
    let decoded: Request = serde_json::from_value(encoded).unwrap();
    assert!(matches!(decoded, Request::Open { session:7,listening_model:Some(p), .. } if p==path));
    assert!(listening.valid(None));
    assert!(!listening.valid(Some(7)));
    assert!(!Request::Open {
        session: 0,
        listening_model: Some(path),
        listening_style: Default::default(),
    }
    .valid(None));
    assert!(Reply::Opened { session: 7 }.answers(&listening));
    assert!(!Reply::Opened { session: 8 }.answers(&listening));
    // Issue #1098: the unlabelled style and the waiting text travel only
    // when they differ from the old wire.
    let unlabelled = Request::Open {
        session: 9,
        listening_model: None,
        listening_style: crate::llm::speech::ListeningStyle::Unlabelled,
    };
    let encoded = serde_json::to_value(&unlabelled).unwrap();
    assert_eq!(
        encoded,
        serde_json::json!({"op":"open","session":9,"listening_style":"unlabelled"})
    );
    assert!(matches!(
        serde_json::from_value(encoded).unwrap(),
        Request::Open {
            session: 9,
            listening_model: None,
            listening_style: crate::llm::speech::ListeningStyle::Unlabelled
        }
    ));
    let old_text: Reply =
        serde_json::from_value(serde_json::json!({"kind":"text","session":9,"texts":["a"]}))
            .unwrap();
    assert_eq!(
        old_text,
        Reply::Text {
            session: 9,
            texts: vec!["a".into()],
            waiting: String::new(),
            steps: Default::default(),
        }
    );
    let waiting = Reply::Text {
        session: 9,
        texts: vec![],
        waiting: " so we".into(),
        steps: Default::default(),
    };
    assert_eq!(
        serde_json::to_value(&waiting).unwrap(),
        serde_json::json!({"kind":"text","session":9,"texts":[],"waiting":" so we"})
    );
}

#[tokio::test]
async fn ut_pap_826_listening_waits_out_a_slow_step_dictation_does_not() {
    // CONFORMANCE: REQ-PAP-363 / UT-PAP-826
    // COUNTEREXAMPLE: one speech step slower than the dictation deadline
    // retires the worker during listening, so listening pauses by itself on a
    // busy Mac (issue #1356); or dictation waits as long as listening does.
    let dir = tempfile::tempdir().unwrap();
    // A feed takes 500 ms: past `operation` (150 ms), within `listening` (2 s).
    let model = bounded(WorkerModel::create(fixture("slow_feed", dir.path())))
        .await
        .unwrap();
    let first = pid(dir.path(), 1);
    for labelled in [true, false] {
        let mut stream = if labelled {
            bounded(model.open_listening(dir.path().join("speaker-model"))).await
        } else {
            bounded(model.open_unlabelled()).await
        }
        .unwrap();
        assert_eq!(
            bounded(stream.feed(vec![0.5; 3])).await.unwrap(),
            vec!["heard 3 samples"],
            "labelled {labelled}"
        );
        assert_eq!(bounded(stream.finish()).await.unwrap(), " final tail");
        drop(stream);
        assert!(model.is_ready(), "labelled {labelled}");
        assert!(
            !dir.path().join("worker-2.json").exists(),
            "labelled {labelled}: no replacement"
        );
    }
    // Dictation keeps the short deadline: the same slow step retires the worker.
    let mut stream = bounded(model.open_stream()).await.unwrap();
    assert!(bounded(stream.feed(vec![0.5; 3])).await.is_err());
    #[cfg(unix)]
    assert!(gone(first), "the slow dictation worker is retired");
    drop(stream);
    drop(model);
}

#[cfg(target_os = "macos")]
#[test]
fn ut_pap_827_speech_worker_runs_user_interactive() {
    // CONFORMANCE: REQ-PAP-363 / UT-PAP-827
    // COUNTEREXAMPLE: the speech worker's runtime threads keep the default
    // scheduling class, so builds and other background work on a busy Mac run
    // before listening (issue #1356).
    fn class() -> libc::qos_class_t {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut priority = 0;
        // Reads the calling thread's own class only.
        unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut priority) };
        class
    }
    let interactive =
        |c: libc::qos_class_t| matches!(c, libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE);
    // A thread the worker did not raise starts at the default class.
    assert!(!interactive(std::thread::spawn(class).join().unwrap()));
    let runtime = build_runtime().unwrap();
    let (worker, blocking) = runtime.block_on(async {
        let worker = tokio::spawn(async { class() }).await.unwrap();
        let blocking = tokio::task::spawn_blocking(class).await.unwrap();
        (worker, blocking)
    });
    assert!(interactive(worker), "runtime worker threads");
    assert!(interactive(blocking), "blocking-pool threads");
    runtime.shutdown_background();
}

#[test]
fn ut_pap_196_init_backend_preserves_voxtral_wire_format_and_supports_nemotron() {
    // CONFORMANCE: REQ-PAP-170 / UT-PAP-196
    // COUNTEREXAMPLE: adding Nemotron backend breaks existing Voxtral worker Init JSON compatibility or drops backend: "nemotron" across IPC.
    let voxtral = Init {
        port: 9000,
        token: "tok".into(),
        snapshot: std::path::PathBuf::from("/tmp/voxtral"),
        revision: "rev-v".into(),
        efficient: false,
        backend: SpeechBackend::Voxtral,
    };
    let encoded_voxtral = serde_json::to_value(&voxtral).unwrap();
    assert!(encoded_voxtral.get("backend").is_none());

    let legacy: Init = serde_json::from_str(
        r#"{"port":9000,"token":"tok","snapshot":"/tmp/voxtral","revision":"rev-v","efficient":false}"#,
    )
    .unwrap();
    assert_eq!(legacy.backend, SpeechBackend::Voxtral);

    let nemotron = Init {
        port: 9001,
        token: "tok2".into(),
        snapshot: std::path::PathBuf::from("/tmp/nemotron"),
        revision: "rev-n".into(),
        efficient: false,
        backend: SpeechBackend::Nemotron,
    };
    let encoded_nemotron = serde_json::to_value(&nemotron).unwrap();
    assert_eq!(encoded_nemotron["backend"], "nemotron");
    let decoded: Init = serde_json::from_value(encoded_nemotron).unwrap();
    assert_eq!(decoded.backend, SpeechBackend::Nemotron);

    let pin = crate::speech::pin::SpeechPin::shipped_nemotron().unwrap();
    assert_eq!(SpeechBackend::from_repo(&pin.repo), SpeechBackend::Nemotron);
    assert_eq!(
        SpeechBackend::from_repo("mistralai/Voxtral"),
        SpeechBackend::Voxtral
    );
}
