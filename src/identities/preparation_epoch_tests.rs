use super::*;

struct HeldSnapshot {
    released: Mutex<bool>,
    wake: std::sync::Condvar,
    entered: tokio::sync::Notify,
    once: std::sync::atomic::AtomicBool,
}
impl HeldSnapshot {
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.wake.notify_all();
    }
    fn hold(&self) {
        self.entered.notify_one();
        let mut released = self.released.lock().unwrap();
        while !*released {
            released = self.wake.wait(released).unwrap();
        }
    }
}
struct ReleaseSnapshot(Arc<HeldSnapshot>);
impl Drop for ReleaseSnapshot {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ut_pap_201_metadata_and_resume_snapshots_never_adopt_restored_epoch() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: metadata or cached/uncached resume resolves a captured
    // old profile path after a wait and starts/reuses the replacement owner.
    for operation in ["metadata", "resume-cached", "resume-uncached"] {
        for retire in [false, true] {
            let dir = TempDir::new().unwrap();
            let registry = Arc::new(start_registry(dir.path()).await);
            let active = registry.current();
            let target = registry
                .create("Captured Library owner")
                .await
                .unwrap()
                .fingerprint;
            let old = registry.document_runtimes.lock().await[&target].clone();
            old.library_thumbnails.stop().await;
            let document = old
                .store
                .create("Old document must stay deleted", "plain", "")
                .unwrap();
            let backup = registry.backup(&target).unwrap();
            let before = tree_snapshot(&old.profile_dir);
            let other = tree_snapshot(&active.profile_dir);
            let held = Arc::new(HeldSnapshot {
                released: Mutex::new(false),
                wake: std::sync::Condvar::new(),
                entered: tokio::sync::Notify::new(),
                once: std::sync::atomic::AtomicBool::new(false),
            });
            let _release = ReleaseSnapshot(held.clone());
            let observer = held.clone();
            let phase = if operation == "metadata" {
                "library-metadata-snapshot"
            } else {
                "preparation-resume-snapshot"
            };
            old.document_search
                .test_observe_work(Arc::new(move |event| {
                    if event == phase
                        && !observer
                            .once
                            .swap(true, std::sync::atomic::Ordering::SeqCst)
                    {
                        observer.hold();
                    }
                }));
            if operation == "resume-uncached" {
                registry.document_runtimes.lock().await.remove(&target);
            }
            let owner = registry.clone();
            let current = active.clone();
            let pending = tokio::spawn(async move {
                if operation == "metadata" {
                    tokio::task::spawn_blocking(move || {
                        owner.library_metadata_targets(&current, true)
                    })
                    .await
                    .unwrap()
                    .map(|_| ())
                } else {
                    owner
                        .resume_library_preparation(Arc::new(
                            crate::model_registry::ModelRegistry::fixed(vec![]),
                        ))
                        .await;
                    Ok(())
                }
            });
            tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
                .await
                .unwrap();
            if retire {
                registry
                    .retire(
                        &target,
                        RETIRE_CONFIRMATION,
                        RetireEvidence::LoseContinuity {
                            acknowledgement: CONTINUITY_LOSS.into(),
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    tree_snapshot(&registry.retired_profile_path(&target).unwrap()),
                    before
                );
                registry.delete_retired(&target).unwrap();
            } else {
                registry.delete_identity(&target, "DELETE").await.unwrap();
            }
            assert!(!old.profile_dir.exists());
            let record = registry
                .restore(
                    backup.export.backup.as_bytes(),
                    &backup.export.recovery_code,
                    "Fresh Library owner",
                )
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(&record).unwrap(),
                serde_json::json!({"fingerprint":target,"display_name":"Fresh Library owner","state":"established","background_reception":false,"accept_requests":false})
            );
            let fresh = registry.document_runtimes.lock().await[&target].clone();
            fresh.library_thumbnails.stop().await;
            assert!(
                !Arc::ptr_eq(&fresh.library_preparation, &old.library_preparation),
                "SERVICES reused old Arc across actual key-only restore"
            );
            assert!(fresh.store.list().unwrap().is_empty());
            assert!(fresh.store.read(&document.id).is_err());
            let fresh_doc = fresh
                .store
                .create("New postrestore source", "plain", "")
                .unwrap();
            let status = serde_json::to_value(fresh.library_preparation.status()).unwrap();
            let fresh_bytes = tree_snapshot(&fresh.profile_dir);
            assert!(!fresh.library_preparation.test_started());
            held.release();
            let result = pending.await.unwrap();
            if operation == "metadata" {
                assert!(matches!(result,Err(IdentitiesError::Corrupt(e))if e.contains("closed")));
            } else {
                result.unwrap();
            }
            assert!(Arc::ptr_eq(
                &registry.document_runtimes.lock().await[&target],
                &fresh
            ));
            assert!(
                !fresh.library_preparation.test_started(),
                "old resume started the replacement service"
            );
            assert_eq!(
                serde_json::to_value(fresh.library_preparation.status()).unwrap(),
                status
            );
            assert_eq!(tree_snapshot(&fresh.profile_dir), fresh_bytes);
            assert_eq!(fresh.store.list().unwrap().len(), 1);
            assert_eq!(
                fresh.store.read(&fresh_doc.id).unwrap().meta.title,
                "New postrestore source"
            );
            assert!(fresh.store.read(&document.id).is_err());
            assert_eq!(registry.current().fingerprint, active.fingerprint);
            assert_eq!(tree_snapshot(&active.profile_dir), other);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ut_pap_201_admitted_metadata_constructor_drains_before_retire_or_delete() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: root surgery runs while a genuine already-admitted foreign
    // metadata store/folder constructor is held before its first creating work.
    for retire in [false, true] {
        let dir = TempDir::new().unwrap();
        let registry = Arc::new(start_registry(dir.path()).await);
        let bystander = registry.current();
        let target = registry
            .create("Admitted metadata owner")
            .await
            .unwrap()
            .fingerprint;
        let old = registry
            .document_runtimes
            .lock()
            .await
            .remove(&target)
            .unwrap();
        old.library_thumbnails.stop().await;
        old.store
            .create("Exact admitted source", "plain", "")
            .unwrap();
        let before = tree_snapshot(&old.profile_dir);
        let other = tree_snapshot(&bystander.profile_dir);
        let held = Arc::new(HeldSnapshot {
            released: Mutex::new(false),
            wake: std::sync::Condvar::new(),
            entered: tokio::sync::Notify::new(),
            once: std::sync::atomic::AtomicBool::new(false),
        });
        let _release = ReleaseSnapshot(held.clone());
        let observer = held.clone();
        let draining = Arc::new(tokio::sync::Notify::new());
        let drain_phase = draining.clone();
        old.document_search
            .test_observe_work(Arc::new(move |phase| {
                if phase == "library-metadata-admitted"
                    && !observer
                        .once
                        .swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    observer.hold();
                } else if phase == "drain" {
                    drain_phase.notify_one();
                }
            }));
        let owner = registry.clone();
        let current = bystander.clone();
        let metadata =
            tokio::task::spawn_blocking(move || owner.library_metadata_targets(&current, true));
        held.entered.notified().await;
        let owner = registry.clone();
        let identity = target.clone();
        let removal = tokio::spawn(async move {
            if retire {
                owner
                    .retire(
                        &identity,
                        RETIRE_CONFIRMATION,
                        RetireEvidence::LoseContinuity {
                            acknowledgement: CONTINUITY_LOSS.into(),
                        },
                    )
                    .await
            } else {
                owner.delete_identity(&identity, "DELETE").await
            }
        });
        draining.notified().await;
        assert!(!removal.is_finished());
        assert!(old.profile_dir.is_dir());
        assert_eq!(tree_snapshot(&old.profile_dir), before);
        held.release();
        let result = metadata.await.unwrap().unwrap();
        assert!(result
            .iter()
            .any(|(profile, _, _, _)| profile.fingerprint == target));
        removal.await.unwrap().unwrap();
        assert!(!old.profile_dir.exists());
        if retire {
            assert_eq!(
                tree_snapshot(&registry.retired_profile_path(&target).unwrap()),
                before
            );
        }
        assert_eq!(tree_snapshot(&bystander.profile_dir), other);
        assert_eq!(registry.current().fingerprint, bystander.fingerprint);
    }
}
