use super::*;
use base64::Engine;
use std::sync::atomic::{AtomicBool, Ordering};

struct TaskDropped(Arc<AtomicBool>);
impl Drop for TaskDropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}
fn png() -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        424,
        600,
        image::Rgb([23, 85, 130]),
    ))
    .write_to(&mut bytes, image::ImageFormat::Png)
    .unwrap();
    bytes.into_inner()
}
fn fixture() -> (tempfile::TempDir, Arc<LibraryThumbnails>, DocumentMeta) {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    std::fs::create_dir(&profile).unwrap();
    let store =
        Arc::new(DocumentStore::new(profile.join("documents"), "abcdef12".repeat(8)).unwrap());
    let service = LibraryThumbnails::open(
        profile,
        root.path().join("derived"),
        "identity".into(),
        store.clone(),
    );
    let meta = store.create("Saved", "plain", "").unwrap();
    (root, service, meta)
}

#[tokio::test]
async fn ut_pap_661_shutdown_joins_writer_preserves_queue_and_closes_owner() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: abort without joining leaves the writer alive, a retained
    // service recreates files after deletion, or shutdown discards source/jobs.
    let (root, service, meta) = fixture();
    let id = &meta.id;
    let doc = service.store.read(id).unwrap();
    let html = service.store.standalone_html(id).unwrap();
    let history = service.store.read_chat(id).unwrap();
    let revision = VersionToken::derive(&doc.meta, &doc.body_html).body;
    let key = VersionToken::digest(&json!([service.identity, id, RENDERER, html]).to_string());
    let job = service.state.lock().unwrap().pending[id].clone();
    let job_path = service.root.join("pending").join(id);
    let queued = std::fs::read(&job_path).unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let observed = dropped.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    *service.worker.lock().await = Some(tokio::spawn(async move {
        let _writer = TaskDropped(observed);
        started.send(()).unwrap();
        std::future::pending::<()>().await;
    }));
    ready.await.unwrap();
    service.stop().await;
    assert!(
        dropped.load(Ordering::SeqCst),
        "writer destruction precedes return"
    );
    assert!(service.worker.lock().await.is_none());
    service.stop().await;
    service.start().await;
    assert!(
        service.worker.lock().await.is_none(),
        "retained starts cannot reopen"
    );
    assert_eq!(
        service.metadata(&meta),
        json!({"state":"missing","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    assert!(service.enroll(id).is_err());
    assert!(!service
        .publish(
            id,
            &job.token,
            RenderedSource {
                meta: &meta,
                html: &html,
                revision: &revision,
                key: &key
            },
            &png()
        )
        .unwrap());
    service.fail(id, &job.token, "late error".into()).unwrap();
    service.purge(id).unwrap();
    assert_eq!(std::fs::read(&job_path).unwrap(), queued);
    assert_eq!(service.store.standalone_html(id).unwrap(), html);
    assert_eq!(service.store.read_meta(id).unwrap(), meta);
    assert_eq!(service.store.read_chat(id).unwrap(), history);
    assert_eq!(service.store.read(id).unwrap().body_html, doc.body_html);
    assert!(!service.image_path(id, &key).exists());
    assert!(service.record(id).unwrap().is_none());

    // Explicit restore/factory admission creates a new owner, even if an old
    // request retains the closed Arc. Its durable token and source are intact.
    let reopened = LibraryThumbnails::open(
        service.profile.clone(),
        root.path().join("derived"),
        service.identity.clone(),
        service.store.clone(),
    );
    assert!(!Arc::ptr_eq(&service, &reopened));
    assert_eq!(reopened.state.lock().unwrap().pending[id].token, job.token);
    assert_eq!(reopened.state.lock().unwrap().pending[id].error, job.error);
    assert_eq!(
        reopened.metadata(&meta),
        json!({"state":"pending","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    assert!(reopened
        .publish(
            id,
            &job.token,
            RenderedSource {
                meta: &meta,
                html: &html,
                revision: &revision,
                key: &key
            },
            &png()
        )
        .unwrap());
    assert_eq!(
        reopened.metadata(&meta),
        json!({"state":"current","revision":revision,"render_key":key,"url":format!("/api/documents/{id}/thumbnail/{key}"),"width":424,"height":600,"error":null})
    );
    assert_eq!(
        service.metadata(&meta),
        json!({"state":"missing","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    reopened.stop().await;
    std::fs::remove_dir_all(&service.profile).unwrap();
    std::fs::remove_dir_all(&service.root).unwrap();
    service.start().await;
    reopened.start().await;
    assert!(service.enroll(id).is_err());
    assert!(reopened.enroll(id).is_err());
    service.purge(id).unwrap();
    assert!(!service.profile.exists());
    assert!(!service.root.exists());
}

#[tokio::test]
async fn ut_pap_661_cancelled_shutdown_keeps_join_barrier_and_live_resume() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: a cancelled shutdown loses an unfinished task handle,
    // the next lifecycle returns early, or live failure resume remains closed.
    let (_root, service, meta) = fixture();
    let html = service.store.standalone_html(&meta.id).unwrap();
    let history = service.store.read_chat(&meta.id).unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let observed = dropped.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    *service.worker.lock().await = Some(tokio::task::spawn_blocking(move || {
        let _writer = TaskDropped(observed);
        started.send(()).unwrap();
        let _ = wait.recv();
    }));
    ready.await.unwrap();
    let closing = service.clone();
    let first = tokio::spawn(async move { closing.stop().await });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !service.state.lock().unwrap().closed {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!first.is_finished(), "join waits for an executing writer");
    assert!(!dropped.load(Ordering::SeqCst));
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert!(service
        .worker
        .lock()
        .await
        .as_ref()
        .is_some_and(|task| !task.is_finished()));
    let closing = service.clone();
    let second = tokio::spawn(async move { closing.stop().await });
    tokio::task::yield_now().await;
    assert!(!second.is_finished());
    release.send(()).unwrap();
    second.await.unwrap();
    assert!(dropped.load(Ordering::SeqCst));
    assert!(service.worker.lock().await.is_none());
    service.resume().await;
    assert!(!service.state.lock().unwrap().closed);
    assert!(service.state.lock().unwrap().discovering);
    assert!(service.worker.lock().await.is_some());
    service.enroll(&meta.id).unwrap();
    service.stop().await;
    assert_eq!(service.store.standalone_html(&meta.id).unwrap(), html);
    assert_eq!(service.store.read_meta(&meta.id).unwrap(), meta);
    assert_eq!(service.store.read_chat(&meta.id).unwrap(), history);
}
#[test]
fn ut_pap_661_renderer_policy_requeues_legacy_success_without_source_changes() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: a successful host-dependent v1 image remains current,
    // requires Retry to regenerate, or changes source/history while being replaced.
    let expected = if cfg!(windows) {
        "webview2-first-page-v1-light"
    } else {
        "wk-first-page-v2-light"
    };
    assert_eq!(RENDERER, expected);
    let (_root, service, meta) = fixture();
    let id = &meta.id;
    let source = service.store.standalone_html(id).unwrap();
    let history = service.store.read_chat(id).unwrap();
    let doc = service.store.read(id).unwrap();
    let revision = VersionToken::derive(&doc.meta, &doc.body_html).body;
    let key = VersionToken::digest(&json!([service.identity, id, RENDERER, source]).to_string());
    let bytes = png();
    let publish = |token: &str| {
        service
            .publish(
                id,
                token,
                RenderedSource {
                    meta: &meta,
                    html: &source,
                    revision: &revision,
                    key: &key,
                },
                &bytes,
            )
            .unwrap()
    };
    let token = service.state.lock().unwrap().pending[id].token.clone();
    assert!(publish(&token));
    let current = service.record(id).unwrap().unwrap();
    let mut legacy = current.clone();
    legacy.renderer = "wk-first-page-v1".into();
    legacy.render_key =
        VersionToken::digest(&json!([service.identity, id, legacy.renderer, source]).to_string());
    assert_ne!(legacy.render_key, key);
    atomic(&service.image_path(id, &legacy.render_key), &bytes).unwrap();
    atomic(
        &service.root.join("records").join(id),
        &serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    assert!(!service.current(&meta, &legacy));
    assert_eq!(
        service.metadata(&meta),
        json!({"state":"missing","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    assert!(service.image(id, &legacy.render_key).is_err());
    service.state.lock().unwrap().discovering = true;
    service.discover().unwrap();
    assert_eq!(
        service.metadata(&meta),
        json!({"state":"pending","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    let token = service.state.lock().unwrap().pending[id].token.clone();
    assert!(publish(&token));
    let replaced = service.record(id).unwrap().unwrap();
    assert_eq!(
        Record {
            completed_at: current.completed_at.clone(),
            ..replaced
        },
        current
    );
    assert_eq!(
        service.metadata(&meta),
        json!({"state":"current","revision":revision,"render_key":key,"url":format!("/api/documents/{id}/thumbnail/{key}"),"width":424,"height":600,"error":null})
    );
    assert_eq!(service.image(id, &key).unwrap(), bytes);
    assert!(service.image(id, &legacy.render_key).is_err());
    service.state.lock().unwrap().discovering = true;
    service.discover().unwrap();
    assert!(service.state.lock().unwrap().pending.is_empty());
    assert_eq!(service.store.standalone_html(id).unwrap(), source);
    assert_eq!(service.store.read_meta(id).unwrap(), meta);
    assert_eq!(service.store.read_chat(id).unwrap(), history);
}

#[test]
fn ut_pap_661_records_projection_tokens_and_source_failure() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: stale/foreign pixels are current, token replacement is lost, metadata reads bodies,
    // delete leaks ownership or a cache failure refuses an authoritative save.
    let (_root, service, meta) = fixture();
    let id = &meta.id;
    let missing = json!({"state":"pending","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null});
    assert_eq!(service.metadata(&meta), missing);
    let token = service.state.lock().unwrap().pending[id].token.clone();
    let doc = service.store.read(id).unwrap();
    let html = service.store.standalone_html(id).unwrap();
    let revision = VersionToken::derive(&doc.meta, &doc.body_html).body;
    let key = VersionToken::digest(&json!([service.identity, id, RENDERER, html]).to_string());
    let bytes = png();
    assert!(!service
        .publish(
            id,
            "obsolete",
            RenderedSource {
                meta: &meta,
                html: &html,
                revision: &revision,
                key: &key
            },
            &bytes
        )
        .unwrap());
    assert!(!service
        .publish(
            id,
            &token,
            RenderedSource {
                meta: &meta,
                html: &html,
                revision: &revision,
                key: &"0".repeat(64)
            },
            &bytes
        )
        .unwrap());
    assert!(service
        .publish(
            id,
            &token,
            RenderedSource {
                meta: &meta,
                html: &html,
                revision: &revision,
                key: &key
            },
            &bytes
        )
        .unwrap());
    let record = service.record(id).unwrap().unwrap();
    let value = serde_json::to_value(&record).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 10);
    assert_eq!(value["schema"], 1);
    assert_eq!(value["identity"], "identity");
    assert_eq!(value["document_id"], *id);
    assert_eq!(value["revision"], revision);
    assert_eq!(value["render_key"], key);
    assert_eq!(value["renderer"], RENDERER);
    assert_eq!(value["source_modified"], meta.modified);
    assert_eq!(value["width"], 424);
    assert_eq!(value["height"], 600);
    assert!(value["completed_at"].as_str().unwrap().contains('T'));
    assert_eq!(
        service.metadata(&meta),
        json!({"state":"current","revision":revision,"render_key":key,"url":format!("/api/documents/{id}/thumbnail/{key}"),"width":424,"height":600,"error":null})
    );
    assert_eq!(service.image(id, &key).unwrap(), bytes);
    assert!(service.image(id, "../bad").is_err());
    assert!(service.image(id, &"0".repeat(64)).is_err());
    for variant in 0..8 {
        let mut wrong = record.clone();
        match variant {
            0 => wrong.identity = "foreign".into(),
            1 => wrong.document_id = "other".into(),
            2 => wrong.renderer = "old".into(),
            3 => wrong.source_modified = "old".into(),
            4 => wrong.schema = 2,
            5 => wrong.revision = "invalid".into(),
            6 => wrong.render_key = "invalid".into(),
            _ => wrong.width = 0,
        };
        assert!(!service.current(&meta, &wrong));
    }
    // Nonparseable source proves metadata does not deserialize/load payload HTML.
    let path = service
        .profile
        .join("documents")
        .join(id)
        .join("document.html");
    std::fs::write(&path, "Not HTML body markers").unwrap();
    assert_eq!(service.metadata(&meta)["state"], "current");
    std::fs::write(&path, &html).unwrap();
    service.enroll(id).unwrap();
    let token = service.state.lock().unwrap().pending[id].token.clone();
    service.enroll(id).unwrap();
    assert!(!service
        .publish(
            id,
            &token,
            RenderedSource {
                meta: &meta,
                html: &html,
                revision: &revision,
                key: &key
            },
            &bytes
        )
        .unwrap());
    assert_eq!(service.metadata(&meta)["state"], "pending");
    let token = service.state.lock().unwrap().pending[id].token.clone();
    service
        .fail(id, &token, "Renderer unavailable".into())
        .unwrap();
    let failed = service.metadata(&meta);
    assert_eq!(
        failed,
        json!({"state":"failed","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":"Renderer unavailable"})
    );
    let profile = service.profile.clone();
    let store = service.store.clone();
    let derived = service.root.parent().unwrap().to_path_buf();
    drop(service);
    let service = LibraryThumbnails::open(profile, derived, "identity".into(), store);
    assert_eq!(service.metadata(&meta), failed);
    service.retry(id).unwrap();
    assert_eq!(service.metadata(&meta)["state"], "pending");
    std::fs::remove_dir_all(service.root.join("pending")).unwrap();
    std::fs::write(service.root.join("pending"), b"not a directory").unwrap();
    assert!(service
        .store
        .update(id, None, Some("<p>Still saved</p>"), "", None)
        .is_ok());
    assert_eq!(
        crate::document_text::body_text(&service.store.read(id).unwrap().body_html),
        "Still saved"
    );
    assert_ne!(
        service.metadata(&service.store.read_meta(id).unwrap())["state"],
        "current"
    );
}
#[test]
fn ut_pap_661_complete_renderer_protocol_refusals() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: protocol error, non-PNG, wrong dimensions or absent pixels become a ready thumbnail.
    let bytes = png();
    let value = json!({"protocol_version":1,"width":424,"height":600,"data_base64":base64::engine::general_purpose::STANDARD.encode(&bytes),"error":null});
    assert_eq!(
        renderer::parse(&serde_json::to_vec(&value).unwrap()).unwrap(),
        bytes
    );
    for (field, replacement) in [
        ("protocol_version", json!(2)),
        ("width", json!(425)),
        ("height", json!(0)),
        ("data_base64", json!("")),
        ("data_base64", json!("not base64")),
        ("error", json!("Unavailable")),
        ("error", json!("")),
    ] {
        let mut wrong = value.clone();
        wrong[field] = replacement;
        assert!(renderer::parse(&serde_json::to_vec(&wrong).unwrap()).is_err());
    }
    let mut wrong = value.clone();
    wrong["unknown"] = json!(1);
    assert!(renderer::parse(&serde_json::to_vec(&wrong).unwrap()).is_err());
    assert!(renderer::parse(b"{}").is_err());
    assert!(renderer::validate_png(&bytes[..30]).is_err());
    assert!(renderer::validate_png(b"<svg/>").is_err());
}

#[test]
fn ut_pap_661_new_package_readers_wait_for_complete_publication() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: create/import/clone exposes document.html without meta.json,
    // a reader sees incomplete received authority, or derived publication alters source/history.
    let mut escaped = Vec::new();
    for variant in ["create", "received", "clone"] {
        let (root, service, original) = fixture();
        service
            .store
            .update(
                &original.id,
                None,
                Some("<p>Saved coastal route</p>"),
                "",
                None,
            )
            .unwrap();
        let author = root.path().join("author");
        std::fs::create_dir(&author).unwrap();
        let identity =
            crate::ledger::identity::NodeIdentity::load_or_generate(&author.join("node.key"))
                .unwrap();
        let canonical = "<!doctype html><html><head><title>Coastal route</title></head><body data-papyrus-body><p>Original coastal route</p></body></html>";
        let ledger = crate::ledger::Ledger::new(root.path().join("ledger.jsonl"));
        let entry = ledger
            .record(
                &identity,
                "source-document",
                canonical.as_bytes(),
                "2026-10-11T10:00:00Z".into(),
            )
            .unwrap();
        let artifact = crate::ledger::proof::embed(canonical, &entry).unwrap();
        let (ready, at_html) = std::sync::mpsc::channel();
        let (release, proceed) = std::sync::mpsc::channel();
        let store = service.store.clone();
        let source_id = original.id.clone();
        let writer = std::thread::spawn(move || {
            crate::document_store::repository::PACKAGE_PUBLICATION_HOOK.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |id| {
                    ready.send(id.to_owned()).unwrap();
                    proceed.recv().unwrap();
                }));
            });
            let result = match variant {
                "create" => store.create("New coastal route", "plain", ""),
                "clone" => store.clone_document(&source_id, ""),
                _ => store.import_received(artifact.as_bytes(), "plain", ""),
            };
            crate::document_store::repository::PACKAGE_PUBLICATION_HOOK
                .with(|hook| *hook.borrow_mut() = None);
            result.unwrap()
        });
        let id = at_html
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let (entered, attempting) = std::sync::mpsc::channel();
        let (finished, result) = std::sync::mpsc::channel();
        let store = service.store.clone();
        let read_id = id.clone();
        let reader = std::thread::spawn(move || {
            let lock = store.lock_doc(&read_id);
            entered.send(()).unwrap();
            let _held = lock.lock().unwrap();
            let value = store.read(&read_id).inspect(|doc| {
                if doc.meta.immutable {
                    assert!(store.received_path(&read_id).is_file());
                }
            });
            finished.send(value).unwrap();
        });
        attempting
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let premature = result.recv_timeout(std::time::Duration::from_millis(100));
        release.send(()).unwrap();
        let meta = writer.join().unwrap();
        reader.join().unwrap();
        let doc = if matches!(premature, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
            result
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
                .unwrap()
        } else {
            escaped.push(format!(
                "{variant}: reader escaped publication: {premature:?}"
            ));
            service.store.read(&id).unwrap()
        };
        assert_eq!(doc.meta, meta);
        assert_eq!(service.metadata(&meta)["state"], "pending");
        let html = service.store.standalone_html(&id).unwrap();
        let revision = VersionToken::derive(&meta, &doc.body_html).body;
        let key = VersionToken::digest(&json!([service.identity, id, RENDERER, html]).to_string());
        let token = service.state.lock().unwrap().pending[&id].token.clone();
        let history = service.store.read_chat(&id).unwrap();
        assert!(service
            .publish(
                &id,
                &token,
                RenderedSource {
                    meta: &meta,
                    html: &html,
                    revision: &revision,
                    key: &key
                },
                &png()
            )
            .unwrap());
        assert_eq!(service.metadata(&meta)["state"], "current");
        assert_eq!(service.store.standalone_html(&id).unwrap(), html);
        assert_eq!(service.store.read(&id).unwrap().meta, meta);
        assert_eq!(service.store.read_chat(&id).unwrap(), history);
    }
    assert!(escaped.is_empty(), "{}", escaped.join("\n"));
}

#[test]
fn ut_pap_661_complete_packages_recover_only_the_historical_creation_race() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-661
    // COUNTEREXAMPLE: a complete package retains the old missing-meta failure across
    // startup, recovery modifies source/history, or unrelated failures retry endlessly.
    for historical_race in [true, false] {
        let (root, service, meta) = fixture();
        let id = meta.id.clone();
        let error = if historical_race {
            format!("corrupt document state: document '{id}' has a document.html but no meta.json")
        } else {
            "Thumbnail renderer is unavailable".into()
        };
        service.enroll(&id).unwrap();
        let before_job = service.state.lock().unwrap().pending[&id].clone();
        service.fail(&id, &before_job.token, error.clone()).unwrap();
        let source = service.store.standalone_html(&id).unwrap();
        let chat = service.store.read_chat(&id).unwrap();
        let profile = service.profile.clone();
        let store = service.store.clone();
        let identity = service.identity.clone();
        drop(service);
        let reopened =
            LibraryThumbnails::open(profile, root.path().join("derived"), identity, store);
        assert_eq!(reopened.metadata(&meta)["state"], "failed");
        reopened.discover().unwrap();
        let job = reopened.state.lock().unwrap().pending[&id].clone();
        if historical_race {
            assert_eq!(reopened.metadata(&meta)["state"], "pending");
            assert_ne!(job.token, before_job.token);
            assert_eq!(job.error, None);
        } else {
            assert_eq!(reopened.metadata(&meta)["state"], "failed");
            assert_eq!(job.token, before_job.token);
            assert_eq!(job.error, Some(error));
        }
        assert_eq!(reopened.store.standalone_html(&id).unwrap(), source);
        assert_eq!(reopened.store.read_meta(&id).unwrap(), meta);
        assert_eq!(reopened.store.read_chat(&id).unwrap(), chat);
        reopened.state.lock().unwrap().discovering = true;
        reopened.discover().unwrap();
        assert_eq!(reopened.state.lock().unwrap().pending[&id].token, job.token);
    }
}

#[test]
fn ut_pap_789_a_renderer_that_stopped_gets_one_new_attempt_per_start() {
    // CONFORMANCE: REQ-PAP-360 / UT-PAP-789
    // COUNTEREXAMPLE: after the server that could not start its renderer is
    // replaced, every preview it failed stays failed until the author presses
    // Retry on each card (#1307).
    for (error, retried) in [
        (format!("{}: signal: 6 (SIGABRT)", renderer::STOPPED), true),
        ("Broken pipe (os error 32)".to_string(), true),
        (
            "EOF while parsing a value at line 1 column 0".to_string(),
            true,
        ),
        ("page too large".to_string(), false),
    ] {
        let (root, service, meta) = fixture();
        let id = meta.id.clone();
        service.enroll(&id).unwrap();
        let token = service.state.lock().unwrap().pending[&id].token.clone();
        service.fail(&id, &token, error.clone()).unwrap();
        assert_eq!(service.metadata(&meta)["state"], "failed");
        let (profile, store, identity) = (
            service.profile.clone(),
            service.store.clone(),
            service.identity.clone(),
        );
        drop(service);
        let reopened =
            LibraryThumbnails::open(profile, root.path().join("derived"), identity, store);
        let job = reopened.state.lock().unwrap().pending[&id].clone();
        assert_eq!(job.token, token);
        if retried {
            assert_eq!(reopened.metadata(&meta)["state"], "pending", "{error}");
            assert_eq!(job.error, None);
        } else {
            assert_eq!(reopened.metadata(&meta)["state"], "failed");
            assert_eq!(job.error, Some(error));
        }
    }
}
