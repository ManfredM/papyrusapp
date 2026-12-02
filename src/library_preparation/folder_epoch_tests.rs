use super::*;
use crate::library_preparation::model_policy_tests::{
    epoch_tests::{files, ReleaseWrite, WriteGate},
    Fixture,
};

#[tokio::test]
async fn ut_pap_656_closed_epoch_refuses_all_scope_publications_and_preserves_full_records() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a root/recursive/direct folder result writes after closure,
    // removes its pending job or changes complete current document provenance.
    for index in 0..5 {
        let f = Fixture::new().await;
        let s = &f.service;
        let snapshots = s.folder_snapshots().unwrap();
        assert_eq!(snapshots.len(), 5);
        let scope = snapshots[index].scope.clone();
        let old = read::<FolderSummary>(&s.root, "folder-summaries", &scope)
            .unwrap()
            .unwrap();
        std::fs::remove_file(s.root.join("folder-summaries").join(scope.key())).unwrap();
        let candidate = s
            .folder_snapshots()
            .unwrap()
            .into_iter()
            .find(|v| v.scope == scope)
            .unwrap();
        write(
            &s.root,
            "folder-pending",
            &scope,
            &Job {
                fingerprint: candidate.fingerprint.clone(),
                error: None,
            },
        )
        .unwrap();
        let snapshot = s
            .folder_snapshots()
            .unwrap()
            .into_iter()
            .find(|v| v.scope == scope)
            .unwrap();
        let configuration = s.status().configuration.unwrap();
        let before = files(f._directory.path());
        let status = serde_json::to_value(s.status()).unwrap();
        let projections = s.folder_summary_scopes().unwrap();
        let calls = (f.a.calls(), f.b.calls());
        let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
        close.drain().await.unwrap();
        close.keep_closed();
        // UNIT-only matching-input promotion: real restore is key-only and
        // independently asserted in registry/router/browser journeys.
        crate::search::promote_profile(&s.profile, || Ok::<(), String>(()))
            .unwrap()
            .unwrap();
        let fresh = LibraryPreparation::open(
            s.profile.clone(),
            s.root.parent().unwrap().to_path_buf(),
            s.identity.clone(),
            s.store.clone(),
            s.folders.clone(),
        )
        .unwrap();
        assert!(!Arc::ptr_eq(s, &fresh));
        let fresh_status = serde_json::to_value(fresh.status()).unwrap();
        assert!(s
            .publish_folder(&snapshot, &configuration, old.summary, old.usage)
            .is_err());
        assert!(s.folder_step(&f.models).await.is_err());
        assert_eq!(files(f._directory.path()), before);
        assert_eq!(serde_json::to_value(s.status()).unwrap(), status);
        assert_eq!(s.folder_summary_scopes().unwrap(), projections);
        assert_eq!((f.a.calls(), f.b.calls()), calls);
        assert_eq!(serde_json::to_value(fresh.status()).unwrap(), fresh_status);
        assert_eq!(fresh.folder_summary_scopes().unwrap(), projections);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ut_pap_656_admitted_folder_commit_drains_before_close_and_keeps_all_fields() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: close passes an admitted folder write or publication changes
    // a scope/provenance/coverage/usage field rather than only the fresh timestamp.
    let f = Fixture::new().await;
    let s = &f.service;
    let scope = Scope::new(None);
    let original = read::<FolderSummary>(&s.root, "folder-summaries", &scope)
        .unwrap()
        .unwrap();
    std::fs::remove_file(s.root.join("folder-summaries").join(scope.key())).unwrap();
    let captured = s
        .folder_snapshots()
        .unwrap()
        .into_iter()
        .find(|v| v.scope == scope)
        .unwrap();
    write(
        &s.root,
        "folder-pending",
        &scope,
        &Job {
            fingerprint: captured.fingerprint.clone(),
            error: None,
        },
    )
    .unwrap();
    let captured = s
        .folder_snapshots()
        .unwrap()
        .into_iter()
        .find(|v| v.scope == scope)
        .unwrap();
    let config = s.status().configuration.unwrap();
    let before = files(f._directory.path());
    let status = serde_json::to_value(s.status()).unwrap();
    let gate = WriteGate::new();
    let _release = ReleaseWrite(gate.clone());
    let held = gate.clone();
    let draining = Arc::new(tokio::sync::Notify::new());
    let d = draining.clone();
    s.authority.set_observer(Arc::new(move |phase| {
        if phase == "preparation-folder-publication" {
            held.hold();
        } else if phase == "drain" {
            d.notify_one();
        }
    }));
    let expected_fingerprint = captured.fingerprint.clone();
    let worker = s.clone();
    let old = original.clone();
    let publication = tokio::task::spawn_blocking(move || {
        worker.publish_folder(&captured, &config, old.summary, old.usage)
    });
    gate.entered.notified().await;
    assert_eq!(s.authority.snapshot(), (false, 1));
    let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
    let drain = tokio::spawn(async move {
        close.drain().await.unwrap();
        close.keep_closed();
    });
    draining.notified().await;
    assert!(!drain.is_finished());
    assert_eq!(files(f._directory.path()), before);
    assert_eq!(serde_json::to_value(s.status()).unwrap(), status);
    gate.release();
    assert!(publication.await.unwrap().unwrap());
    drain.await.unwrap();
    assert_eq!(s.authority.snapshot(), (true, 0));
    let actual = read::<FolderSummary>(&s.root, "folder-summaries", &scope)
        .unwrap()
        .unwrap();
    let mut expected = original;
    expected.completed_at = actual.completed_at.clone();
    expected.membership_fingerprint = expected_fingerprint;
    assert_eq!(
        serde_json::to_value(actual).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert!(read::<Job>(&s.root, "folder-pending", &scope)
        .unwrap()
        .is_none());
    assert_eq!(serde_json::to_value(s.status()).unwrap(), status);
}

#[tokio::test]
async fn ut_pap_656_closed_epoch_refuses_each_folder_reconciliation_branch() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: closed folder discovery enrolls/removes/fails/retries a
    // root/recursive/direct journal, changing any full record or progress field.
    for index in 0..5 {
        for branch in ["enroll", "acknowledge", "retry"] {
            let f = Fixture::new().await;
            let s = &f.service;
            let snapshots = s.folder_snapshots().unwrap();
            let snapshot = &snapshots[index];
            if branch != "acknowledge" {
                std::fs::remove_file(s.root.join("folder-summaries").join(snapshot.scope.key()))
                    .unwrap();
            }
            if branch != "enroll" {
                write(
                    &s.root,
                    "folder-pending",
                    &snapshot.scope,
                    &Job {
                        fingerprint: snapshot.fingerprint.clone(),
                        error: if branch == "retry" {
                            Some("existing folder failure".into())
                        } else {
                            None
                        },
                    },
                )
                .unwrap();
            }
            let before = files(f._directory.path());
            let status = serde_json::to_value(s.status()).unwrap();
            let scopes = s.folder_summary_scopes().unwrap();
            let calls = (f.a.calls(), f.b.calls());
            let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
            close.drain().await.unwrap();
            close.keep_closed();
            let refused = if branch == "retry" {
                s.retry().is_err()
            } else {
                s.folder_step(&f.models).await.is_err()
            };
            assert!(refused, "{index}/{branch}");
            assert_eq!(files(f._directory.path()), before);
            assert_eq!(serde_json::to_value(s.status()).unwrap(), status);
            assert_eq!(s.folder_summary_scopes().unwrap(), scopes);
            assert_eq!((f.a.calls(), f.b.calls()), calls);
        }
    }
}

#[tokio::test]
async fn ut_pap_656_aggregate_inference_has_no_permit_and_closed_result_or_error_cannot_commit() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: aggregate inference blocks close or its late success/error
    // creates a folder cache/failure journal after the captured owner closes.
    struct Held {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        fail: bool,
    }
    #[async_trait::async_trait]
    impl crate::llm::LlmClient for Held {
        fn name(&self) -> String {
            "held-aggregate-epoch".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            unreachable!()
        }
        async fn chat_tools(
            &self,
            _: Vec<crate::llm::ToolMessage>,
            _: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            self.entered.notify_one();
            self.release.notified().await;
            if self.fail {
                Err(crate::llm::LlmError::Protocol(
                    "late aggregate failure".into(),
                ))
            } else {
                Ok(crate::llm::ToolChatStep::unmeasured(
                    crate::llm::ToolChatResponse::Message("Late aggregate output".into()),
                ))
            }
        }
    }
    for fail in [false, true] {
        let f = Fixture::new().await;
        let s = &f.service;
        std::fs::remove_file(s.root.join("folder-summaries").join(Scope::new(None).key())).unwrap();
        let held = Arc::new(Held {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            fail,
        });
        let mut entry = f
            .models
            .snapshot()
            .into_iter()
            .find(|e| e.id == "gemini/model-a" && e.provider == "gemini")
            .unwrap();
        entry.client = Some(held.clone());
        let models = ModelRegistry::fixed(vec![entry]);
        let worker = s.clone();
        let cycle = tokio::spawn(async move { worker.cycle(&models).await });
        held.entered.notified().await;
        assert_eq!(s.authority.snapshot(), (false, 0));
        let before = files(f._directory.path());
        let status = serde_json::to_value(s.status()).unwrap();
        let scopes = s.folder_summary_scopes().unwrap();
        let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
        close.drain().await.unwrap();
        close.keep_closed();
        assert!(!cycle.is_finished());
        held.release.notify_one();
        assert!(cycle.await.unwrap().is_err());
        assert_eq!(s.authority.snapshot(), (true, 0));
        let mut expected = status;
        expected["state"] = json!("waiting");
        expected["last_error"] = json!("Search owner is closed");
        expected["sequence"] =
            json!(expected["sequence"].as_u64().unwrap() + if fail { 1 } else { 2 });
        assert_eq!(serde_json::to_value(s.status()).unwrap(), expected);
        assert_eq!(files(f._directory.path()), before);
        assert_eq!(s.folder_summary_scopes().unwrap(), scopes);
    }
}
