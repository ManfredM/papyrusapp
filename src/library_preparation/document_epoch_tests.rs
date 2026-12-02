use super::*;

pub(crate) fn files(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(
        base: &std::path::Path,
        path: &std::path::Path,
        output: &mut BTreeMap<String, Vec<u8>>,
    ) {
        if !path.exists() {
            return;
        }
        if path.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                visit(base, &entry.unwrap().path(), output);
            }
        } else {
            output.insert(
                path.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                std::fs::read(path).unwrap(),
            );
        }
    }
    let mut output = BTreeMap::new();
    visit(root, root, &mut output);
    output
}

#[tokio::test]
async fn ut_pap_653_closed_epoch_refuses_each_document_mutator_without_ack_or_policy_change() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: a retained closed service saves policy, requeues/fails,
    // acknowledges a job or publishes fresh/reused cache despite unchanged source.
    for operation in [
        "configure",
        "retry",
        "enroll",
        "acknowledge",
        "fail",
        "fresh",
        "reuse",
        "cycle",
        "start",
    ] {
        let fixture = Fixture::new().await;
        let service = &fixture.service;
        let id = &fixture.documents[0];
        service.enroll(id, false).unwrap();
        let pending = service.state.lock().unwrap().pending[id].clone();
        let record = persistence::read_summary(&service.root, id)
            .unwrap()
            .unwrap();
        let configuration = service.status().configuration.unwrap();
        if operation == "retry" {
            service
                .fail(id, &pending.token, "existing failure".into())
                .unwrap();
        }
        let before_status = serde_json::to_value(service.status()).unwrap();
        let before_files = files(fixture._directory.path());
        let before_sources = source_truth(service, &fixture.documents);
        let before_docs = document_projections(service, &fixture.documents);
        let before_folders = service.folder_summary_scopes().unwrap();
        let calls = (fixture.a.calls(), fixture.b.calls());
        let mut close = crate::search::SearchClose::for_profile(&service.profile, None);
        close.drain().await.unwrap();
        close.keep_closed();
        let refused = match operation {
            "configure" => {
                let mut candidate = configuration.clone();
                candidate.model = Some(model("model-b"));
                service.configure(candidate, &fixture.models).is_err()
            }
            "retry" => service.retry().is_err(),
            "enroll" => service.enroll(id, true).is_err(),
            "acknowledge" => service.acknowledge(id, &pending.token, true).is_err(),
            "fail" => service
                .fail(id, &pending.token, "late failure".into())
                .is_err(),
            "fresh" => service
                .publish(id, &pending.token, &configuration, record)
                .is_err(),
            "reuse" => service
                .reuse_cached(id, &pending.token, &configuration, record)
                .is_err(),
            "cycle" => service.cycle(&fixture.models).await.is_err(),
            "start" => {
                service.start(Arc::new(ModelRegistry::fixed(fixture.models.snapshot())));
                !service.state.lock().unwrap().started
            }
            _ => unreachable!(),
        };
        assert!(refused, "closed operation {operation} was admitted");
        assert_eq!(
            serde_json::to_value(service.status()).unwrap(),
            before_status,
            "{operation}: complete Status/configuration/folder fields"
        );
        assert_eq!(
            files(fixture._directory.path()),
            before_files,
            "{operation}: every source/cache/journal byte"
        );
        assert_eq!(source_truth(service, &fixture.documents), before_sources);
        assert_eq!(
            document_projections(service, &fixture.documents),
            before_docs
        );
        assert_eq!(service.folder_summary_scopes().unwrap(), before_folders);
        assert_eq!((fixture.a.calls(), fixture.b.calls()), calls);
    }
}

pub(crate) struct WriteGate {
    released: Mutex<bool>,
    wake: std::sync::Condvar,
    pub(crate) entered: tokio::sync::Notify,
}
impl WriteGate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            released: Mutex::new(false),
            wake: std::sync::Condvar::new(),
            entered: tokio::sync::Notify::new(),
        })
    }
    pub(crate) fn hold(&self) {
        self.entered.notify_one();
        let mut r = self.released.lock().unwrap();
        while !*r {
            r = self.wake.wait(r).unwrap();
        }
    }
    pub(crate) fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.wake.notify_all();
    }
}
pub(crate) struct ReleaseWrite(pub(crate) Arc<WriteGate>);
impl Drop for ReleaseWrite {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ut_pap_653_admitted_document_write_is_drained_before_root_surgery() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: retirement drains before an admitted publication finishes,
    // or closing invalidates a valid already-admitted atomic cache/job commit.
    let f = Fixture::new().await;
    let s = &f.service;
    let id = f.documents[0].clone();
    s.enroll(&id, false).unwrap();
    let pending = s.state.lock().unwrap().pending[&id].clone();
    let record = persistence::read_summary(&s.root, &id).unwrap().unwrap();
    let configuration = s.status().configuration.unwrap();
    let sources = source_truth(s, &f.documents);
    let before = files(f._directory.path());
    let status = serde_json::to_value(s.status()).unwrap();
    let gate = WriteGate::new();
    let _release = ReleaseWrite(gate.clone());
    let held = gate.clone();
    let draining = Arc::new(tokio::sync::Notify::new());
    let d = draining.clone();
    s.authority.set_observer(Arc::new(move |phase| {
        if phase == "preparation-document-publication" {
            held.hold();
        } else if phase == "drain" {
            d.notify_one();
        }
    }));
    let worker = s.clone();
    let token = pending.token.clone();
    let document = id.clone();
    let saved = record.clone();
    let c = configuration.clone();
    let publication =
        tokio::task::spawn_blocking(move || worker.publish(&document, &token, &c, saved));
    gate.entered.notified().await;
    assert_eq!(s.authority.snapshot(), (false, 1));
    let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
    let drain = tokio::spawn(async move {
        close.drain().await.unwrap();
        close.keep_closed();
    });
    draining.notified().await;
    assert!(!drain.is_finished());
    assert_eq!(s.authority.snapshot(), (true, 1));
    assert_eq!(files(f._directory.path()), before);
    assert_eq!(serde_json::to_value(s.status()).unwrap(), status);
    gate.release();
    assert!(publication.await.unwrap().unwrap());
    drain.await.unwrap();
    assert_eq!(s.authority.snapshot(), (true, 0));
    assert!(!s.state.lock().unwrap().pending.contains_key(&id));
    assert_eq!(
        persistence::read_summary(&s.root, &id).unwrap(),
        Some(record)
    );
    let mut expected = status;
    expected["sequence"] = json!(expected["sequence"].as_u64().unwrap() + 1);
    expected["queued"] = json!(0);
    expected["state"] = json!("up_to_date");
    expected["last_completion"] = json!(
        persistence::read_summary(&s.root, &id)
            .unwrap()
            .unwrap()
            .completed_at
    );
    assert_eq!(serde_json::to_value(s.status()).unwrap(), expected);
    assert_eq!(source_truth(s, &f.documents), sources);
}

#[tokio::test]
async fn ut_pap_653_inference_holds_no_lifecycle_permit_and_late_output_cannot_publish() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: profile close waits for a held provider response or a reply
    // after close changes any cache, pending job, policy or authored source.
    struct Held {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl LlmClient for Held {
        fn name(&self) -> String {
            "held-epoch-fixture".into()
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
            _: Vec<ToolMessage>,
            _: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(crate::llm::ToolChatStep::unmeasured(
                ToolChatResponse::Message("Late held inference output".into()),
            ))
        }
    }
    let f = Fixture::new().await;
    let s = &f.service;
    let id = &f.documents[0];
    s.store
        .update(
            id,
            None,
            Some("<p>New source needing a real new summary.</p>"),
            "",
            None,
        )
        .unwrap();
    s.enroll(id, true).unwrap();
    let held = Arc::new(Held {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let mut entry = f
        .models
        .snapshot()
        .into_iter()
        .find(|e| e.id == "gemini/model-a" && e.provider == "gemini")
        .unwrap();
    entry.client = Some(held.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    let before = files(f._directory.path());
    let source = source_truth(s, &f.documents);
    let worker = s.clone();
    let cycle = tokio::spawn(async move { worker.cycle(&models).await });
    held.entered.notified().await;
    assert_eq!(
        s.authority.snapshot(),
        (false, 0),
        "no permit is retained over provider await"
    );
    let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
    close.drain().await.unwrap();
    close.keep_closed();
    assert!(!cycle.is_finished());
    assert_eq!(s.authority.snapshot(), (true, 0));
    let during = serde_json::to_value(s.status()).unwrap();
    held.release.notify_one();
    let _ = cycle.await.unwrap();
    let after = serde_json::to_value(s.status()).unwrap();
    let mut expected = during;
    expected["state"] = json!("waiting");
    expected["last_error"] = json!("Search owner is closed");
    expected["sequence"] = json!(expected["sequence"].as_u64().unwrap() + 1);
    assert_eq!(after, expected);
    assert_eq!(files(f._directory.path()), before);
    assert_eq!(source_truth(s, &f.documents), source);
}

#[tokio::test]
async fn ut_pap_653_canonical_service_reuse_and_matching_input_new_epoch_refusal() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: a canonical alias gets a second live service, safe failed
    // close cannot resume, or old SERVICES authority is reused after promotion.
    // This matching-input promotion is UNIT support only, not a document backup:
    // real supported key-only restoration is independently exercised by UT201.
    let f = Fixture::new().await;
    let old = &f.service;
    let open = || {
        LibraryPreparation::open(
            old.profile.join("..").join("profile"),
            old.root.parent().unwrap().to_path_buf(),
            old.identity.clone(),
            old.store.clone(),
            old.folders.clone(),
        )
        .unwrap()
    };
    let alias = open();
    assert!(Arc::ptr_eq(&alias, old));
    drop(alias);
    let mut failed = crate::search::SearchClose::for_profile(&old.profile, None);
    failed.drain().await.unwrap();
    failed.resume_live();
    drop(failed);
    let original = persistence::read_summary(&old.root, &f.documents[0])
        .unwrap()
        .unwrap();
    old.enroll(&f.documents[0], false).unwrap();
    let pending = old.state.lock().unwrap().pending[&f.documents[0]].clone();
    let config = old.status().configuration.unwrap();
    let mut close = crate::search::SearchClose::for_profile(&old.profile, None);
    close.drain().await.unwrap();
    close.keep_closed();
    crate::search::promote_profile(&old.profile, || Ok::<(), String>(()))
        .unwrap()
        .unwrap();
    let fresh = open();
    assert!(!Arc::ptr_eq(old, &fresh));
    assert!(!fresh.same_epoch(&old.authority));
    assert!(Arc::ptr_eq(&fresh, &open()));
    fresh.step(&f.models).await.unwrap();
    fresh.folder_step(&f.models).await.unwrap();
    let status = serde_json::to_value(fresh.status()).unwrap();
    let all = files(f._directory.path());
    let summaries = document_projections(&fresh, &f.documents);
    let scopes = fresh.folder_summary_scopes().unwrap();
    let calls = (f.a.calls(), f.b.calls());
    assert!(old.configure(config.clone(), &f.models).is_err());
    assert!(old.retry().is_err());
    assert!(old.enroll(&f.documents[0], true).is_err());
    assert!(old
        .acknowledge(&f.documents[0], &pending.token, true)
        .is_err());
    assert!(old
        .fail(&f.documents[0], &pending.token, "late error".into())
        .is_err());
    assert!(old
        .publish(&f.documents[0], &pending.token, &config, original.clone())
        .is_err());
    assert!(old
        .reuse_cached(&f.documents[0], &pending.token, &config, original)
        .is_err());
    assert!(old.cycle(&f.models).await.is_err());
    assert_eq!(files(f._directory.path()), all);
    assert_eq!(serde_json::to_value(fresh.status()).unwrap(), status);
    assert_eq!(document_projections(&fresh, &f.documents), summaries);
    assert_eq!(fresh.folder_summary_scopes().unwrap(), scopes);
    assert_eq!((f.a.calls(), f.b.calls()), calls);
    assert!(!old.state.lock().unwrap().started);
    old.start(Arc::new(ModelRegistry::fixed(f.models.snapshot())));
    assert!(!old.state.lock().unwrap().started);
}

#[tokio::test]
async fn ut_pap_653_expired_service_and_failed_promotion_preserve_valid_cache() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: an expired SERVICES Weak reuses a dead service, failed
    // promotion reopens ownership, or safe failed-live recovery loses notes.
    let f = Fixture::new().await;
    let weak = Arc::downgrade(&f.service);
    let before = files(f._directory.path());
    let records = document_projections(&f.service, &f.documents);
    let scopes = f.service.folder_summary_scopes().unwrap();
    let f = f.reopen();
    assert!(weak.upgrade().is_none());
    assert_eq!(files(f._directory.path()), before);
    assert_eq!(document_projections(&f.service, &f.documents), records);
    assert_eq!(f.service.folder_summary_scopes().unwrap(), scopes);
    let s = &f.service;
    let status = serde_json::to_value(s.status()).unwrap();
    let mut close = crate::search::SearchClose::for_profile(&s.profile, None);
    close.drain().await.unwrap();
    assert_eq!(
        crate::search::promote_profile(&s.profile, || Err::<(), _>(
            "deliberate durable publication failure"
        ))
        .unwrap(),
        Err("deliberate durable publication failure")
    );
    assert!(s.admit().is_err());
    assert_eq!(files(f._directory.path()), before);
    assert_eq!(serde_json::to_value(s.status()).unwrap(), status);
    close.resume_live();
    drop(close);
    assert!(s.admit().is_ok());
    assert_eq!(files(f._directory.path()), before);
    assert_eq!(document_projections(s, &f.documents), records);
    assert_eq!(s.folder_summary_scopes().unwrap(), scopes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ut_pap_693_promoted_document_keeps_its_summary_job() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-693
    // COUNTEREXAMPLE: the rename enrolls and wakes the idle worker before it
    // lands; the worker reads the destination, gets NotFound, deletes the job,
    // and the promoted document stays without a summary until relaunch.
    let f = Fixture::new().await;
    let s = &f.service;
    let stage = DocumentStore::new(
        s.profile.join("copy-staging").join("operation"),
        "abcdef12".repeat(8),
    )
    .unwrap();
    let id = stage.create("Promoted", "plain", "").unwrap().id;
    stage
        .update(&id, None, Some("<p>The pier opens in May.</p>"), "", None)
        .unwrap();
    assert!(s.state.lock().unwrap().pending.is_empty(), "worker is idle");
    let calls = f.a.calls();
    let gate = WriteGate::new();
    let _release = ReleaseWrite(gate.clone());
    let held = gate.clone();
    let locked_at_enrollment = Arc::new(Mutex::new(None));
    let observed = locked_at_enrollment.clone();
    let (store, document) = (s.store.clone(), id.clone());
    s.authority.set_observer(Arc::new(move |phase| {
        if phase == "preparation-enrollment" {
            *observed.lock().unwrap() = Some(store.lock_doc(&document).try_lock().is_err());
            held.hold();
        }
    }));
    let target = s.store.clone();
    let promoted = id.clone();
    let promotion = tokio::task::spawn_blocking(move || {
        crate::identities::copy::promote_package(&stage, &target, &promoted)
    });
    gate.entered.notified().await;
    assert_eq!(
        *locked_at_enrollment.lock().unwrap(),
        Some(true),
        "the destination document lock is held when the job is enrolled"
    );
    let (cycle, promotion) = tokio::join!(s.cycle(&f.models), async {
        gate.release();
        promotion.await.unwrap()
    });
    cycle.unwrap();
    promotion.unwrap();
    let summary = s.summary(&id).unwrap();
    assert_eq!(summary["state"], "current", "{summary}");
    assert!(!summary["record"]["summary"]
        .as_str()
        .unwrap()
        .trim()
        .is_empty());
    assert!(!s.state.lock().unwrap().pending.contains_key(&id));
    assert!(f.a.calls().0 + f.a.calls().1 > calls.0 + calls.1);
}

#[tokio::test]
async fn ut_pap_694_save_without_content_change_never_reruns_folder_summaries() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-694
    // COUNTEREXAMPLE: the folder fingerprint hashes the document's `modified`
    // and the summary record's timestamps, so a save that changes no content
    // prepares the containing folder and every ancestor again with the model.
    let (_directory, service, root) = super::tests::fixture();
    let parent = service.folders.create(None, "Approvals").unwrap();
    let child = service.folders.create(Some(&parent.id), "Tides").unwrap();
    let leaf = service.store.create("Noon tide", "plain", "").unwrap().id;
    service.folders.assign(&leaf, Some(&child.id)).unwrap();
    let body = "<p>Noon high tide reaches two metres.</p>";
    for (id, text) in [(&root, "<p>Delivery is due Tuesday.</p>"), (&leaf, body)] {
        service
            .store
            .update(id, None, Some(text), "", None)
            .unwrap();
    }
    let a = RecordingClient::new("A");
    let mut entry = super::tests::registry("gemini").snapshot().remove(0);
    entry.id = "gemini/model-a".into();
    entry.client = Some(a.clone());
    let models = ModelRegistry::fixed(vec![entry]);
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(model("model-a")),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    for _ in 0..3 {
        service.step(&models).await.unwrap();
    }
    for _ in 0..6 {
        service.folder_step(&models).await.unwrap();
    }
    let scopes = service.folder_summary_scopes().unwrap();
    assert!(scopes.len() >= 3, "{scopes:?}");
    assert!(
        scopes.values().all(|s| s["state"] == "current"),
        "{scopes:?}"
    );
    let calls = a.calls();
    let folder_notes = files(&service.root.join("folder-summaries"));
    let modified = service.store.read(&leaf).unwrap().meta.modified;
    let summary = persistence::read_summary(&service.root, &leaf)
        .unwrap()
        .unwrap();

    service
        .store
        .update(&leaf, None, Some(body), "", None)
        .unwrap();
    for _ in 0..3 {
        service.step(&models).await.unwrap();
    }
    for _ in 0..6 {
        service.folder_step(&models).await.unwrap();
    }

    assert_ne!(
        service.store.read(&leaf).unwrap().meta.modified,
        modified,
        "the save moved the document's timestamp"
    );
    let reused = persistence::read_summary(&service.root, &leaf)
        .unwrap()
        .unwrap();
    assert_ne!(reused.source_modified, summary.source_modified);
    assert_eq!(reused.summary, summary.summary);
    assert_eq!(a.calls(), calls, "no document or folder model call");
    assert_eq!(files(&service.root.join("folder-summaries")), folder_notes);
    assert_eq!(service.folder_summary_scopes().unwrap(), scopes);
}

// Issue #1006 fixture: answers at once and records when each request arrived,
// or holds every request until dropped and reports that it was dropped.
struct Paced {
    hold: bool,
    arrived: Mutex<Vec<std::time::Instant>>,
    entered: tokio::sync::Notify,
    answered: std::sync::atomic::AtomicBool,
}
impl Paced {
    fn new(hold: bool) -> Arc<Self> {
        Arc::new(Self {
            hold,
            arrived: Mutex::new(Vec::new()),
            entered: tokio::sync::Notify::new(),
            answered: false.into(),
        })
    }
    fn models(self: &Arc<Self>, f: &Fixture) -> ModelRegistry {
        let mut entry = f
            .models
            .snapshot()
            .into_iter()
            .find(|e| e.id == "gemini/model-a" && e.provider == "gemini")
            .unwrap();
        entry.client = Some(self.clone());
        ModelRegistry::fixed(vec![entry])
    }
}
#[async_trait::async_trait]
impl LlmClient for Paced {
    fn name(&self) -> String {
        "paced-fixture".into()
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
        _: Vec<ToolMessage>,
        _: &[crate::llm::ToolSpec],
    ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
        self.arrived.lock().unwrap().push(std::time::Instant::now());
        self.entered.notify_one();
        if self.hold {
            std::future::pending::<()>().await;
        }
        self.answered
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(crate::llm::ToolChatStep::unmeasured(
            ToolChatResponse::Message("Paced fixture summary".into()),
        ))
    }
}

#[tokio::test]
async fn ut_pap_695_the_job_enrolled_longest_ago_runs_first() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-695
    // COUNTEREXAMPLE: jobs run in id order, so a document whose id sorts first
    // and keeps being saved starves every document that sorts after it.
    let f = Fixture::new().await;
    let s = &f.service;
    let mut ids = f.documents.to_vec();
    ids.sort();
    let (first, later) = (&ids[0], &ids[1]);
    for (id, body) in [
        (later, "<p>Older change.</p>"),
        (first, "<p>Newer change.</p>"),
    ] {
        s.store.update(id, None, Some(body), "", None).unwrap();
    }
    let paced = Paced::new(false);
    s.step(&paced.models(&f)).await.unwrap();
    let state = s.state.lock().unwrap();
    assert!(!state.pending.contains_key(later), "older job ran first");
    assert!(state.pending.contains_key(first), "newer job still waits");
    drop(state);
    assert_eq!(s.summary(later).unwrap()["state"], "current");
    assert_eq!(paced.arrived.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn ut_pap_695_a_document_is_summarized_only_after_it_settles() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-695
    // COUNTEREXAMPLE: every save wakes the worker and sends a request at once,
    // so a document saving every moment is summarized on every save.
    let f = Fixture::new().await;
    let s = &f.service;
    let settle = std::time::Duration::from_millis(400);
    s.set_settle(settle);
    let id = &f.documents[0];
    s.store
        .update(id, None, Some("<p>First draft.</p>"), "", None)
        .unwrap();
    // The second save enrolls its job after this instant.
    let saved = std::time::Instant::now();
    s.store
        .update(id, None, Some("<p>Second draft.</p>"), "", None)
        .unwrap();
    let paced = Paced::new(false);
    s.step(&paced.models(&f)).await.unwrap();
    let arrived = paced.arrived.lock().unwrap().clone();
    assert_eq!(arrived.len(), 1, "one request for both saves");
    assert!(
        arrived[0].duration_since(saved) >= settle,
        "the request waited for the quiet period after the last save"
    );
    assert_eq!(s.summary(id).unwrap()["state"], "current");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ut_pap_695_a_newer_save_cancels_the_request_in_flight() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-695
    // COUNTEREXAMPLE: only a configuration change cancels; the obsolete request
    // runs to completion, is paid for and then discarded on the token check.
    let f = Fixture::new().await;
    let s = &f.service;
    let id = f.documents[0].clone();
    let before = persistence::read_summary(&s.root, &id).unwrap();
    s.store
        .update(&id, None, Some("<p>First draft.</p>"), "", None)
        .unwrap();
    let paced = Paced::new(true);
    let models = paced.models(&f);
    let worker = s.clone();
    let step = tokio::spawn(async move { worker.step(&models).await });
    paced.entered.notified().await;
    let obsolete = s.state.lock().unwrap().pending[&id].token.clone();
    s.store
        .update(&id, None, Some("<p>Second draft.</p>"), "", None)
        .unwrap();
    step.await.unwrap().unwrap();
    assert!(
        !paced.answered.load(std::sync::atomic::Ordering::SeqCst),
        "the obsolete request was dropped, not answered"
    );
    let state = s.state.lock().unwrap();
    let live = &state.pending[&id];
    assert_ne!(live.token, obsolete);
    assert!(live.error.is_none() && live.body);
    assert!(!state.running);
    drop(state);
    assert_eq!(persistence::read_summary(&s.root, &id).unwrap(), before);
}

#[tokio::test]
async fn ut_pap_696_a_broken_derived_folder_file_is_rebuilt() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-696
    // COUNTEREXAMPLE: one unreadable folder note or job fails the whole folder
    // snapshot, and Retry parses another writer's temporary and fails for good.
    let f = Fixture::new().await;
    let s = &f.service;
    let root_scope = scope(None, false);
    let note = folder_path(s, &root_scope);
    let job = s
        .root
        .join("folder-pending")
        .join(scope_key(&scope(Some(&f.parent), false)));
    let temporary = s
        .root
        .join("folder-pending")
        .join("in-flight.0123456789abcdef.tmp");
    std::fs::write(&note, b"{\"truncated").unwrap();
    std::fs::create_dir_all(job.parent().unwrap()).unwrap();
    std::fs::write(&job, b"not a job").unwrap();
    std::fs::write(&temporary, b"{\"fingerp").unwrap();

    let scopes = s
        .folder_summary_scopes()
        .expect("a broken file is absent, not an error");
    assert_eq!(scopes[&(None, false)]["record"], Value::Null);
    assert!(
        !note.exists() && !job.exists(),
        "broken derived files are removed"
    );
    s.retry().expect("Retry skips temporaries");
    assert_eq!(std::fs::read(&temporary).unwrap(), b"{\"fingerp");
    for _ in 0..6 {
        s.folder_step(&f.models).await.unwrap();
    }
    let rebuilt = s.folder_summary_scopes().unwrap();
    assert!(
        rebuilt.values().all(|v| v["state"] == "current"),
        "{rebuilt:?}"
    );
    assert!(note.exists());
}

#[test]
fn ut_pap_696_startup_ignores_a_leftover_temporary() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-696
    // COUNTEREXAMPLE: a `pending/<id>.tmp` left by a crash is read as a job key
    // and reported as "Invalid preparation key" at every launch.
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("profile");
    std::fs::create_dir(&profile).unwrap();
    let pending = directory
        .path()
        .join("derived/library-preparation-v1/pending");
    std::fs::create_dir_all(&pending).unwrap();
    let leftover = pending.join("abcdef12.0123456789abcdef.tmp");
    std::fs::write(&leftover, b"{\"tok").unwrap();
    let store =
        Arc::new(DocumentStore::new(profile.join("documents"), "abcdef12".repeat(8)).unwrap());
    let service = LibraryPreparation::open(
        profile.clone(),
        directory.path().join("derived"),
        "identity".into(),
        store,
        Arc::new(crate::library_folders::FolderIndex::new(&profile).unwrap()),
    )
    .unwrap();
    assert_eq!(service.status().last_error, None);
    assert!(service.state.lock().unwrap().pending.is_empty());
    assert!(!leftover.exists(), "startup removes the leftover");
}

#[test]
fn ut_pap_696_concurrent_writers_of_one_file_never_collide() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-696
    // COUNTEREXAMPLE: both writers use `<key>.tmp`, so one truncates the
    // other's temporary or renames it away and the other fails with ENOENT.
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("folder-pending").join("scope");
    let start = Arc::new(std::sync::Barrier::new(2));
    let writers: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|label| {
            let (target, start) = (target.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                for index in 0..300 {
                    let job = json!({"fingerprint":format!("{label}-{index}"),"error":null});
                    persistence::atomic(&target, job.to_string().as_bytes())?;
                }
                Ok::<_, String>(())
            })
        })
        .collect();
    for writer in writers {
        writer.join().unwrap().expect("every write lands");
    }
    let last: Value = serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
    assert!(last["fingerprint"].as_str().unwrap().ends_with("-299"));
    let names: Vec<_> = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["scope"], "no temporary is left behind");
}

#[tokio::test]
async fn ut_pap_697_settings_changes_merge_field_by_field() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-697
    // COUNTEREXAMPLE: each window saves its whole stale copy of the settings,
    // so pausing in one window and choosing a model in another undoes the pause.
    let f = Fixture::new().await;
    let s = &f.service;
    let start = s.status().configuration.unwrap();
    assert!(start.enabled && !start.paused);
    let patch = |value: Value| serde_json::from_value::<ConfigurationPatch>(value).unwrap();
    // Two windows, both opened before either change.
    s.update(patch(json!({"paused":true,"language":"en"})), &f.models)
        .unwrap();
    s.update(
        patch(json!({"model":{"model":"gemini/model-b"},"language":"en"})),
        &f.models,
    )
    .unwrap();
    let both = Configuration {
        paused: true,
        model: Some(model("model-b")),
        generation: start.generation + 1,
        ..start.clone()
    };
    assert_eq!(s.status().configuration, Some(both.clone()));
    let saved: Configuration =
        serde_json::from_slice(&std::fs::read(s.profile.join("library-preparation.json")).unwrap())
            .unwrap();
    assert_eq!(saved, both);
    // An absent model keeps it; an explicit null chooses none.
    s.update(patch(json!({"paused":false})), &f.models).unwrap();
    assert_eq!(
        s.status().configuration.unwrap().model,
        Some(model("model-b"))
    );
    s.update(patch(json!({"model":null,"enabled":false})), &f.models)
        .unwrap();
    let none = s.status().configuration.unwrap();
    assert_eq!((none.model, none.enabled), (None, false));
    assert!(serde_json::from_value::<ConfigurationPatch>(json!({"generation":9})).is_err());
    assert_eq!(
        s.update(patch(json!({"enabled":true})), &f.models),
        Err("Choose a preparation model before enabling summaries".into())
    );
}
