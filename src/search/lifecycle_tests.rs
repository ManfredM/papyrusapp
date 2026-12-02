use super::*;
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Condvar,
};
use tempfile::TempDir;

struct Hold {
    taken: AtomicBool,
    released: Mutex<bool>,
    wake: Condvar,
    entered: tokio::sync::Notify,
}
impl Hold {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            taken: AtomicBool::new(false),
            released: Mutex::new(false),
            wake: Condvar::new(),
            entered: tokio::sync::Notify::new(),
        })
    }
    fn stop_here(&self) {
        if self.taken.swap(true, Ordering::SeqCst) {
            return;
        }
        self.entered.notify_one();
        let mut released = self.released.lock().unwrap();
        while !*released {
            released = self.wake.wait(released).unwrap();
        }
    }
    async fn wait(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(10), self.entered.notified())
            .await
            .expect("actual writer entered");
    }
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.wake.notify_all();
    }
}
struct Release(Arc<Hold>);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release();
    }
}
fn fixture(documents: bool) -> (TempDir, Arc<DocumentSearchService>, Option<String>) {
    let root = TempDir::new().unwrap();
    let store =
        Arc::new(DocumentStore::new(root.path().join("documents"), "identity-a".into()).unwrap());
    let folders = Arc::new(FolderIndex::new(root.path()).unwrap());
    let id = documents.then(|| {
        let meta = store.create("Lifecycle", "plain", "").unwrap();
        store
            .update(
                &meta.id,
                None,
                Some("<p>Original real lifecycle document</p>"),
                "",
                None,
            )
            .unwrap();
        meta.id
    });
    let service = DocumentSearchService::open(root.path(), "identity-a".into(), store, folders);
    (root, service, id)
}
fn source(service: &DocumentSearchService, id: &str) -> serde_json::Value {
    json!({"document":service.store.read(id).unwrap(),"chat":service.store.read_chat(id).unwrap(),"history":service.store.history_envelope(id).unwrap()})
}
fn hook(
    service: &Arc<DocumentSearchService>,
    phase: &'static str,
    hold: &Arc<Hold>,
) -> tokio::sync::mpsc::UnboundedReceiver<String> {
    let (events, receive) = tokio::sync::mpsc::unbounded_channel();
    let hold = hold.clone();
    service.work.set_observer(Arc::new(move |observed| {
        events.send(observed.to_owned()).ok();
        if observed == phase {
            hold.stop_here();
        }
    }));
    receive
}
async fn event(events: &mut tokio::sync::mpsc::UnboundedReceiver<String>, expected: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if events.recv().await.expect("phase observation") == expected {
                return;
            }
        }
    })
    .await
    .expect("actual lifecycle phase");
}
fn install_index(service: &Arc<DocumentSearchService>) {
    let (index, partial) = service.rebuild().unwrap();
    let mut state = service.state.lock().unwrap();
    state.index = Some(index);
    state.health = if partial {
        SearchHealth::Partial
    } else {
        SearchHealth::Ready
    };
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_close_drains_real_rebuild_and_metadata_repair() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: close returns while an actual zero/nonzero rebuild or
    // metadata repair is held, or a closed retained entry writes again.
    for (documents, catalogue_only) in [(false, false), (true, false), (true, true)] {
        let (_root, service, id) = fixture(documents);
        if catalogue_only {
            install_index(&service);
            *service.catalogue.lock().unwrap() = None;
        }
        let before = id.as_ref().map(|id| source(&service, id));
        let hold = Hold::new();
        let _release = Release(hold.clone());
        let mut events = hook(
            &service,
            if catalogue_only {
                "catalogue"
            } else {
                "rebuild"
            },
            &hold,
        );
        service.schedule_rebuild();
        hold.wait().await;
        assert_eq!(service.work.snapshot(), (false, 1));
        let mut close = service.close();
        close.keep_closed();
        event(&mut events, "close").await;
        let draining = tokio::spawn(async move {
            close.drain().await.unwrap();
            close
        });
        event(&mut events, "drain").await;
        assert!(!draining.is_finished());
        assert_eq!(service.work.snapshot(), (true, 1));
        hold.release();
        let close = draining.await.unwrap();
        assert_eq!(service.work.snapshot(), (true, 0));
        assert_eq!(id.as_ref().map(|id| source(&service, id)), before);
        let snapshot = tree(service.profile_dir.as_path());
        service.retry();
        service.schedule_rebuild();
        service.schedule_catalogue_repair();
        if let Some(id) = &id {
            service.schedule_upsert(id.clone());
            service.schedule_delete(id.clone());
            assert!(service.upsert(id).is_err());
            assert!(service.delete(id).is_err());
        }
        assert!(service.rebuild().is_err());
        assert!(service.rebuild_catalogue(&[]).is_err());
        assert!(service.drain_pending().is_err());
        assert_eq!(service.work.snapshot(), (true, 0));
        assert_eq!(tree(&service.profile_dir), snapshot);
        drop(close);
    }
}
fn tree(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(path: &Path, base: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    visit(&path, base, out)
                } else {
                    out.insert(
                        path.strip_prefix(base).unwrap().to_path_buf(),
                        std::fs::read(&path).unwrap(),
                    );
                }
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(path, path, &mut result);
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_533_close_drains_queued_incremental_and_reentrant_work() {
    // CONFORMANCE: REQ-PAP-301 / UT-PAP-533
    // COUNTEREXAMPLE: a queued upsert/delete escapes the drain, follow-up
    // scheduling reopens closed admission, or committed source/tokens drift.
    let (_root, service, id) = fixture(true);
    let id = id.unwrap();
    install_index(&service);
    service
        .store
        .update(&id, None, Some("<p>Changed lifecycle body</p>"), "", None)
        .unwrap();
    let before = source(&service, &id);
    let hold = Hold::new();
    let _release = Release(hold.clone());
    let mut events = hook(&service, "incremental", &hold);
    service.schedule_rebuild();
    hold.wait().await;
    service.schedule_delete(id.clone());
    // This new token was not in the held drain snapshot. A real duplicate
    // rebuild request asks finish_incremental to attempt a pending follow-up.
    let later = service
        .store
        .create("Later durable work", "plain", "")
        .unwrap();
    let later_token = changes::snapshot(&service.profile_dir)
        .unwrap()
        .into_iter()
        .find(|(id, _)| id == &later.id)
        .unwrap()
        .1;
    service.schedule_rebuild();
    assert_eq!(service.work.snapshot(), (false, 2));
    let mut close = service.close();
    close.keep_closed();
    event(&mut events, "close").await;
    let draining = tokio::spawn(async move {
        close.drain().await.unwrap();
        close
    });
    event(&mut events, "drain").await;
    assert!(!draining.is_finished());
    assert_eq!(service.work.snapshot(), (true, 2));
    hold.release();
    let _close = draining.await.unwrap();
    assert_eq!(service.work.snapshot(), (true, 0));
    assert_eq!(source(&service, &id), before);
    event(&mut events, "follow-up").await;
    let pending = changes::snapshot(&service.profile_dir).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0, later.id);
    assert_eq!(pending[0].1, later_token);
    assert!(later_token.body);
    assert_eq!(service.status().health, SearchHealth::Partial);
    let hit = service
        .search("Changed lifecycle", false, 10, "Owner")
        .unwrap();
    // Issue #1169: on Windows a drained close lets go of the index, so the
    // profile's folder can move; recovery rebuilds it.
    if cfg!(windows) {
        assert!(hit.results.is_empty());
    } else {
        assert_eq!(hit.results.len(), 1);
        assert_eq!(hit.results[0].document_id, id);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_cancelled_close_recovers_only_current_live_owner() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: cancellation resumes before real work drains, loses a
    // later close barrier, or an old ticket opens a newer/retired/restored owner.
    let (_root, service, id) = fixture(true);
    let id = id.unwrap();
    let before = source(&service, &id);
    let hold = Hold::new();
    let _release = Release(hold.clone());
    let mut events = hook(&service, "rebuild", &hold);
    service.schedule_rebuild();
    hold.wait().await;
    let close = service.close();
    let waiting = tokio::spawn(async move {
        close.drain().await.unwrap();
        close
    });
    event(&mut events, "drain").await;
    waiting.abort();
    assert!(matches!(waiting.await, Err(error) if error.is_cancelled()));
    assert_eq!(service.work.snapshot(), (true, 1));
    hold.release();
    event(&mut events, "recovered").await;
    let mut final_close = service.close();
    final_close.keep_closed();
    final_close.drain().await.unwrap();
    assert_eq!(service.work.snapshot(), (true, 0));
    assert_eq!(source(&service, &id), before);

    for outcome in ["newer-close", "retiring", "removed-root", "restored-owner"] {
        let (root, service, id) = fixture(true);
        let id = id.unwrap();
        install_index(&service);
        let before = source(&service, &id);
        let mut old = service.close();
        old.drain().await.unwrap();
        let newer = if outcome == "newer-close" {
            let mut newer = service.close();
            newer.keep_closed();
            newer.drain().await.unwrap();
            Some(newer)
        } else {
            None
        };
        if outcome == "retiring" {
            old.keep_closed();
        }
        let restored;
        if outcome == "removed-root" || outcome == "restored-owner" {
            let retired = root.path().with_extension(format!("retired-{outcome}"));
            crate::library_fs::rename(root.path(), &retired).unwrap();
            if outcome == "restored-owner" {
                crate::library_fs::rename(&retired, root.path()).unwrap();
                super::lifecycle::promote_profile(root.path(), || Ok::<_, String>(()))
                    .unwrap()
                    .unwrap();
                restored = Some(DocumentSearchService::open(
                    root.path(),
                    service.fingerprint.clone(),
                    service.store.clone(),
                    service.folders.clone(),
                ));
            } else {
                restored = None;
                std::fs::remove_dir_all(retired).unwrap();
            }
        } else {
            restored = None;
        }
        drop(old);
        assert_eq!(service.work.snapshot(), (true, 0));
        assert!(service.rebuild().is_err());
        if let Some(restored) = restored {
            assert!(!Arc::ptr_eq(&service, &restored));
            assert_eq!(restored.work.snapshot(), (false, 0));
            assert_eq!(source(&restored, &id), before);
        } else if outcome != "removed-root" {
            assert_eq!(source(&service, &id), before);
        }
        drop(newer);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_cancelled_first_waiter_cannot_skip_second_drain() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: dropping the first caller loses its live work barrier,
    // or its delayed recovery reopens a newer keep-closed operation.
    let (_root, service, _) = fixture(false);
    let hold = Hold::new();
    let _release = Release(hold.clone());
    let mut events = hook(&service, "rebuild", &hold);
    service.schedule_rebuild();
    hold.wait().await;
    let first = service.close();
    let waiting = tokio::spawn(async move {
        first.drain().await.unwrap();
        first
    });
    event(&mut events, "drain").await;
    waiting.abort();
    assert!(matches!(waiting.await, Err(error) if error.is_cancelled()));
    let mut second = service.close();
    second.keep_closed();
    let draining = tokio::spawn(async move {
        second.drain().await.unwrap();
        second
    });
    event(&mut events, "drain").await;
    assert!(!draining.is_finished());
    assert_eq!(service.work.snapshot(), (true, 1));
    hold.release();
    let _second = draining.await.unwrap();
    event(&mut events, "cancelled-recovery-finished").await;
    assert_eq!(service.work.snapshot(), (true, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_operation_error_still_joins_actual_engine() {
    // CONFORMANCE: REQ-PAP-301 / UT-PAP-532
    // COUNTEREXAMPLE: an ordinary application error skips actual engine join,
    // poisons otherwise-proven quiescence or rewrites authoritative source.
    let (_root, service, id) = fixture(true);
    let id = id.unwrap();
    let before = source(&service, &id);
    let metadata = service
        .profile_dir
        .join("documents")
        .join(&id)
        .join("meta.json");
    let original = std::fs::read(&metadata).unwrap();
    let joined = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = joined.clone();
    let injected = Arc::new(AtomicBool::new(false));
    let changed = injected.clone();
    let path = metadata.clone();
    service.work.set_observer(Arc::new(move |phase| {
        if phase == "writer-opened" && !changed.swap(true, Ordering::SeqCst) {
            std::fs::write(&path, b"deliberate malformed synthetic metadata").unwrap();
        }
        if phase == "engine-joined" {
            observed.fetch_add(1, Ordering::SeqCst);
        }
    }));
    assert!(service.rebuild().is_err());
    assert!(injected.load(Ordering::SeqCst));
    assert_eq!(joined.load(Ordering::SeqCst), 1);
    assert!(!service.work.unsafe_shutdown());
    assert_eq!(service.work.snapshot(), (false, 0));
    assert_eq!(
        std::fs::read(&metadata).unwrap(),
        b"deliberate malformed synthetic metadata"
    );
    std::fs::write(&metadata, original).unwrap();
    assert_eq!(source(&service, &id), before);
    let mut close = service.close();
    close.keep_closed();
    close.drain().await.unwrap();
    assert_eq!(service.work.snapshot(), (true, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_join_error_refuses_drain_and_stays_unsafe() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: a failed engine-join result is mistaken for quiescence,
    // Retry/resume/factory clears it, or its status drops a documented field.
    // This models the join-result error branch after an actual successful
    // engine wait; it does not claim that a real engine panic was joined.
    let (_root, service, id) = fixture(true);
    let id = id.unwrap();
    install_index(&service);
    let before = source(&service, &id);
    let mut expected = service.status();
    service.test_inject_join_error();
    assert!(service.rebuild().is_err());
    expected.health = SearchHealth::Failed;
    expected.phase = None;
    expected.retryable = false;
    expected.failure_category = Some(SearchFailureCategory::Unknown);
    assert_eq!(service.status(), expected);
    assert!(service.work.unsafe_shutdown());
    assert_eq!(service.work.snapshot(), (true, 0));
    let baseline = tree(&service.profile_dir);
    let published = std::sync::atomic::AtomicBool::new(false);
    assert!(super::lifecycle::promote_profile(&service.profile_dir, || {
        published.store(true, Ordering::SeqCst);
        Ok::<_, String>(())
    })
    .is_err());
    assert!(
        !published.load(Ordering::SeqCst),
        "unsafe ownership refuses before filesystem publication"
    );
    assert_eq!(tree(&service.profile_dir), baseline);
    assert_eq!(service.status(), expected);
    let mut close = service.close();
    assert!(close.drain().await.is_err());
    close.resume_live();
    service.retry();
    service.schedule_upsert(id.clone());
    service.schedule_delete(id.clone());
    assert!(service.rebuild().is_err());
    assert!(service.upsert(&id).is_err());
    assert!(service.delete(&id).is_err());
    assert_eq!(service.status(), expected);
    assert_eq!(service.work.snapshot(), (true, 0));
    assert_eq!(tree(&service.profile_dir), baseline);
    assert_eq!(source(&service, &id), before);
    let external_derived = service
        .profile_dir
        .parent()
        .unwrap()
        .join("refused-external-derived");
    let refused = DocumentSearchService::open_at(
        &service.profile_dir,
        &external_derived,
        service.fingerprint.clone(),
        service.store.clone(),
        service.folders.clone(),
    );
    assert!(refused.work.unsafe_shutdown());
    assert!(!external_derived.exists());
    assert_eq!(tree(&service.profile_dir), baseline);
    let restored = DocumentSearchService::open(
        &service.profile_dir,
        service.fingerprint.clone(),
        service.store.clone(),
        service.folders.clone(),
    );
    assert!(restored.work.unsafe_shutdown());
    assert_eq!(restored.work.snapshot(), (true, 0));
    assert!(restored.rebuild().is_err());
    assert_eq!(
        serde_json::to_value(restored.status()).unwrap(),
        json!({"health":"failed","generation":0,"phase":null,"processed_documents":0,"total_documents":null,"excluded_documents":0,"exclusion_reasons":{"unreadable":0,"too_large":0,"token_limit":0,"passage_limit":0,"projection_failed":0},"retryable":false,"failure_category":"unknown"})
    );
    assert_eq!(tree(&service.profile_dir), baseline);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_old_writer_join_failure_poisons_current_factory_owner() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: a late failed join on an old owner poisons only itself,
    // allowing a replacement registration to write into the same profile.
    let (_root, old, id) = fixture(true);
    let id = id.unwrap();
    let before = source(&old, &id);
    let admitted = old.work.admit().unwrap();
    let engine_dir = old.profile_dir.join("actual-engine-join-branch");
    std::fs::create_dir(&engine_dir).unwrap();
    let index = Index::create_in_dir(&engine_dir, schema()).unwrap();
    let mut writer = JoinedWriter::new(index.writer(20_000_000).unwrap(), &old.work);
    let current = DocumentSearchService::open(
        &old.profile_dir,
        old.fingerprint.clone(),
        old.store.clone(),
        old.folders.clone(),
    );
    assert!(Arc::ptr_eq(&current.work, &old.work));
    assert_eq!(current.work.snapshot(), (false, 1));
    old.test_inject_join_error();
    assert!(writer.finish().is_err());
    drop(admitted);
    assert!(old.work.unsafe_shutdown());
    assert!(current.work.unsafe_shutdown());
    assert_eq!(old.work.snapshot(), (true, 0));
    assert_eq!(current.work.snapshot(), (true, 0));
    let mut close = current.close();
    assert!(close.drain().await.is_err());
    close.resume_live();
    current.retry();
    assert_eq!(current.work.snapshot(), (true, 0));
    assert!(current.rebuild().is_err());
    assert_eq!(source(&current, &id), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_unsafe_registration_survives_all_old_strong_references() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: forgetting a weak owner clears unsafe quiescence and a
    // same-process alias factory moves caches or admits replacement writes.
    let (root, service, id) = fixture(true);
    let id = id.unwrap();
    install_index(&service);
    let store = service.store.clone();
    let folders = service.folders.clone();
    let fingerprint = service.fingerprint.clone();
    let before = source(&service, &id);
    service.test_inject_join_error();
    assert!(service.rebuild().is_err());
    let weak = Arc::downgrade(&service.work);
    let baseline = tree(root.path());
    drop(service);
    assert!(
        weak.upgrade().is_none(),
        "poison persists without retaining safe/old services"
    );
    let target = root.path().join("refused-unsafe-derived");
    let reopened = DocumentSearchService::open_at(
        &root.path().join("."),
        &target,
        fingerprint,
        store,
        folders,
    );
    assert!(!target.exists());
    assert!(reopened.work.unsafe_shutdown());
    assert_eq!(reopened.work.snapshot(), (true, 0));
    let status = reopened.status();
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        json!({"health":"failed","generation":0,"phase":null,"processed_documents":0,"total_documents":null,"excluded_documents":0,"exclusion_reasons":{"unreadable":0,"too_large":0,"token_limit":0,"passage_limit":0,"projection_failed":0},"retryable":false,"failure_category":"unknown"})
    );
    assert_eq!(tree(root.path()), baseline);
    assert_eq!(source(&reopened, &id), before);
    assert!(reopened.rebuild().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_factories_share_closure_until_explicit_promotion() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: another canonical/alias factory owns independent counts,
    // closed/expired/missing-root factories write, or refused publication resets closure.
    let (root, first, id) = fixture(true);
    let id = id.unwrap();
    install_index(&first);
    let before = source(&first, &id);
    let second = DocumentSearchService::open(
        &root.path().join("."),
        first.fingerprint.clone(),
        first.store.clone(),
        first.folders.clone(),
    );
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(Arc::ptr_eq(&first.work, &second.work));
    assert!(Arc::ptr_eq(&first.operation, &second.operation));
    let admitted = second.work.admit().unwrap();
    assert_eq!(first.work.snapshot(), (false, 1));
    let mut close = first.close();
    close.keep_closed();
    assert!(second.work.admit().is_err());
    assert!(super::lifecycle::promote_profile(root.path(), || Ok::<_, String>(())).is_err());
    drop(admitted);
    close.drain().await.unwrap();
    let baseline = tree(root.path());
    let refused = super::lifecycle::promote_profile(root.path(), || {
        Err::<(), _>("actual publication refused")
    });
    assert_eq!(refused, Ok(Err("actual publication refused")));
    let closed = DocumentSearchService::open(
        root.path(),
        first.fingerprint.clone(),
        first.store.clone(),
        first.folders.clone(),
    );
    assert!(Arc::ptr_eq(&closed.work, &first.work));
    assert_eq!(closed.work.snapshot(), (true, 0));
    assert!(closed.rebuild().is_err());
    assert_eq!(tree(root.path()), baseline);
    assert_eq!(source(&second, &id), before);
    let store = first.store.clone();
    let folders = first.folders.clone();
    let fingerprint = first.fingerprint.clone();
    let weak = Arc::downgrade(&first.work);
    drop(close);
    drop(closed);
    drop(second);
    drop(first);
    assert!(weak.upgrade().is_none());
    let closed = DocumentSearchService::open(
        root.path(),
        fingerprint.clone(),
        store.clone(),
        folders.clone(),
    );
    assert_eq!(closed.work.snapshot(), (true, 0));
    assert!(closed.rebuild().is_err());
    assert_eq!(tree(root.path()), baseline);
    let alias = root.path().with_extension("parent-alias");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path().parent().unwrap(), &alias).unwrap();
    // Windows cannot create the alias without a privilege, so it reaches the
    // closed profile through its own path (issue #1169).
    let alias_leaf = if cfg!(unix) {
        alias.join(root.path().file_name().unwrap())
    } else {
        root.path().to_path_buf()
    };
    let mut stale = closed.close();
    stale.keep_closed();
    stale.drain().await.unwrap();
    std::fs::remove_dir_all(root.path()).unwrap();
    assert!(super::lifecycle::admit_factory(&alias_leaf).is_err());
    let missing = DocumentSearchService::open(
        &alias_leaf,
        fingerprint.clone(),
        store.clone(),
        folders.clone(),
    );
    assert_eq!(missing.work.snapshot(), (true, 0));
    assert!(!root.path().exists());
    std::fs::create_dir(root.path()).unwrap();
    assert_eq!(
        super::lifecycle::promote_profile(root.path(), || Ok::<_, String>(())),
        Ok(Ok(()))
    );
    let fresh = DocumentSearchService::open(root.path(), fingerprint, store, folders);
    assert!(!Arc::ptr_eq(&fresh.work, &closed.work));
    assert_eq!(fresh.work.snapshot(), (false, 0));
    stale.resume_live();
    assert_eq!(closed.work.snapshot(), (true, 0));
    assert_eq!(fresh.work.snapshot(), (false, 0));
    let mut late = closed.close();
    late.keep_closed();
    late.drain().await.unwrap();
    assert_eq!(fresh.work.snapshot(), (false, 0));
    let new_store = fresh.store.clone();
    let new_folders = fresh.folders.clone();
    let new_fingerprint = fresh.fingerprint.clone();
    let fresh_weak = Arc::downgrade(&fresh.work);
    drop(fresh);
    assert!(fresh_weak.upgrade().is_none());
    let next = DocumentSearchService::open(root.path(), new_fingerprint, new_store, new_folders);
    assert_eq!(
        next.work.snapshot(),
        (false, 0),
        "retained old close cannot taint fresh registration"
    );
    #[cfg(unix)]
    std::fs::remove_file(alias).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_factory_open_and_detached_migration_cleanup_are_admitted() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-532
    // COUNTEREXAMPLE: close ignores factory open or its detached obsolete-cache
    // cleanup, or refused factories block on the held writer instead of refusing.
    for phase in ["search-factory", "migration-cleanup"] {
        let (root, service, id) = fixture(true);
        let id = id.unwrap();
        install_index(&service);
        let before = source(&service, &id);
        let hold = Hold::new();
        let _release = Release(hold.clone());
        let mut events = hook(&service, phase, &hold);
        let derived = root.path().join("external-cache");
        if phase == "migration-cleanup" {
            std::fs::create_dir(&derived).unwrap();
            // Issue #1169: as when a profile's search first opens, nothing
            // else maps the old cache; Windows refuses to move mapped files.
            #[cfg(windows)]
            service.release_files();
        }
        let cloned = service.clone();
        let open_path = derived.clone();
        let mut opening = Some(tokio::task::spawn_blocking(move || {
            DocumentSearchService::open_at(
                &cloned.profile_dir,
                &open_path,
                cloned.fingerprint.clone(),
                cloned.store.clone(),
                cloned.folders.clone(),
            )
        }));
        hold.wait().await;
        let _already_opened = if phase == "migration-cleanup" {
            Some(opening.take().unwrap().await.unwrap())
        } else {
            None
        };
        let mut close = service.close();
        close.keep_closed();
        let draining = tokio::spawn(async move {
            close.drain().await.unwrap();
            close
        });
        event(&mut events, "drain").await;
        assert!(!draining.is_finished());
        assert_eq!(service.work.snapshot(), (true, 1));
        let refused = DocumentSearchService::open(
            root.path(),
            service.fingerprint.clone(),
            service.store.clone(),
            service.folders.clone(),
        );
        assert_eq!(refused.work.snapshot(), (true, 1));
        hold.release();
        if let Some(opening) = opening {
            let _opened = opening.await.unwrap();
        }
        let _closed = draining.await.unwrap();
        assert_eq!(service.work.snapshot(), (true, 0));
        assert_eq!(source(&service, &id), before);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_532_unsafe_status_preserves_independent_nonzero_literal() {
    // CONFORMANCE: REQ-PAP-301 / UT-PAP-532
    // COUNTEREXAMPLE: unsafe projection erases a nonzero progress/generation,
    // any one exclusion reason, Some total, or exposes a stale active phase.
    let (_root, service, id) = fixture(true);
    let id = id.unwrap();
    install_index(&service);
    {
        let mut state = service.state.lock().unwrap();
        state.health = SearchHealth::Partial;
        state.generation = 83;
        state.phase = Some(SearchPhase::Publishing);
        state.processed_documents = 17;
        state.total_documents = Some(101);
        state.exclusion_reasons = ExclusionCounts {
            unreadable: 3,
            too_large: 5,
            token_limit: 7,
            passage_limit: 11,
            projection_failed: 13,
        };
    }
    let before = source(&service, &id);
    let baseline = tree(&service.profile_dir);
    service.test_mark_unsafe_shutdown();
    let expected = json!({"health":"failed","generation":83,"phase":null,"processed_documents":17,"total_documents":101,"excluded_documents":39,"exclusion_reasons":{"unreadable":3,"too_large":5,"token_limit":7,"passage_limit":11,"projection_failed":13},"retryable":false,"failure_category":"unknown"});
    assert_eq!(serde_json::to_value(service.status()).unwrap(), expected);
    service.retry();
    assert_eq!(serde_json::to_value(service.status()).unwrap(), expected);
    let mut close = service.close();
    assert!(close.drain().await.is_err());
    close.resume_live();
    assert_eq!(serde_json::to_value(service.status()).unwrap(), expected);
    let mut second = service.close();
    second.keep_closed();
    assert!(second.drain().await.is_err());
    drop(second);
    assert_eq!(serde_json::to_value(service.status()).unwrap(), expected);
    assert_eq!(service.work.snapshot(), (true, 0));
    assert_eq!(tree(&service.profile_dir), baseline);
    assert_eq!(source(&service, &id), before);
}
