//! Byte-identical on-disk layout parity and root-crate conformance verification
//! for `papyrus_core` (REQ-PAP-442, UT-PAP-1139, UT-PAP-1140, UT-PAP-1141).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use papyrus_core::blob_store::{conformance, BlobStore, FsBlobStore, MemoryBlobStore};
use papyrus_core::search::LexicalIndex;
use papyrus_core::stores::{
    BlobDocumentMeta, BlobDocumentStore, BlobFolderStore, BlobShieldChoicesStore,
    BlobToolSettingsStore, BlobUiPreferencesStore, CoreShieldChoice, CoreStoreError,
    CoreToolSettings,
};
use papyrus_core::turns::{
    has_applied_step, DecisionResolution, DurableTurnRunner, DurableTurnState, DurableTurnStore,
    PendingDecision, StepAction, ToolExecutionOutcome, TurnEventKind, TurnStatus, TurnStepDriver,
};
use papyrus_core::vault_crypto::{
    chunk_name, derive_chunk_keys, is_vault_syncable, open_chunk, seal_chunk,
};

use crate::library_folders::FolderIndex;
use crate::shield::store::{self as desktop_shield, Choice};
use crate::store::{ChatTurn, DocumentStore};
use crate::tool_controls::{IllustrationProvider, ToolSettingsStore};
use crate::ui_preferences::UiPreferenceStore;

/// CONFORMANCE: REQ-PAP-442 / UT-PAP-1139
/// COUNTEREXAMPLE: `MemoryBlobStore` or `FsBlobStore` referenced through the root
/// `papyrus` crate fails conditional-write `If-Match` concurrency, `put_immutable`
/// idempotency, or traversal-key rejection.
#[test]
fn ut_pap_1139_root_blob_store_conformance() {
    futures::executor::block_on(async {
        let mem = MemoryBlobStore::new();
        conformance::verify_blob_store(&mem).await;

        let dir = tempfile::tempdir().unwrap();
        let fs_store = FsBlobStore::new(dir.path());
        conformance::verify_blob_store(&fs_store).await;
    });
}

/// CONFORMANCE: REQ-PAP-442 / UT-PAP-1140
/// COUNTEREXAMPLE: Portable `papyrus_core` document stores, lexical search, or
/// Vault crypto primitives behave inconsistently when invoked from root `papyrus`.
#[test]
fn ut_pap_1140_root_portable_core_stores() {
    futures::executor::block_on(async {
        let mem = Arc::new(MemoryBlobStore::new());
        let docs = BlobDocumentStore::new(mem, "documents");
        let created = docs
            .create(
                &BlobDocumentMeta {
                    id: "doc-root-check".into(),
                    node: "fp-root".into(),
                    title: "Root Check".into(),
                    design: "plain".into(),
                    created: "2026-12-01T20:00:00Z".into(),
                    modified: "2026-12-01T20:00:00Z".into(),
                    archived: false,
                    immutable: false,
                    extra: BTreeMap::new(),
                },
                "<p>Hello core</p>",
                "",
            )
            .await
            .unwrap();
        assert_eq!(created.meta.id, "doc-root-check");

        let mut index = LexicalIndex::new();
        index.upsert("doc-root-check", "portable core storage");
        assert_eq!(index.search("portable core", 3)[0].0, "doc-root-check");

        let keys = derive_chunk_keys(&[7u8; 32], b"salt").unwrap();
        let name = chunk_name(&keys.name_key, "documents/doc-root-check/document.html");
        let sealed = seal_chunk(&keys.enc_key, &[1u8; 12], name.as_bytes(), b"data").unwrap();
        assert_eq!(
            open_chunk(&keys.enc_key, &[1u8; 12], name.as_bytes(), &sealed).unwrap(),
            b"data"
        );
        assert!(!is_vault_syncable("selection.json"));
    });
}

/// CONFORMANCE: REQ-PAP-442 / UT-PAP-1141
/// COUNTEREXAMPLE: Opening an existing desktop profile root via `FsBlobStore`
/// fails to locate `documents/<id>/document.html`, `meta.json`, `chat.json`,
/// `ui-preferences.json`, `tools.json`, `library-folders.json`, or
/// `privacy-shield/choices.json`, or creates sidecar files that diverge from
/// the desktop layout.
#[test]
fn ut_pap_1141_desktop_fs_blob_store_layout_parity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. Write desktop state through desktop stores.
    let ui_prefs = UiPreferenceStore::open(root);
    ui_prefs
        .set("papyrus-library-workspace", Some("cards".into()))
        .unwrap();

    let tool_store = ToolSettingsStore::open(root);
    let mut updated_tools = tool_store.get().unwrap();
    updated_tools.illustrations.provider = IllustrationProvider::Local;
    updated_tools.illustrations.enabled = Some(true);
    updated_tools.cloud_uploads.auto_approve = false;
    tool_store.put(updated_tools).unwrap();

    desktop_shield::set_document_choice(root, "doc-sample", Some(Choice::ReplaceAll)).unwrap();

    let docs = DocumentStore::new(root.join("documents"), "0123456789abcdef".into()).unwrap();
    let created = docs.create("Desktop Original", "plain", "").unwrap();
    let v0 = docs.version_token(&created.id).unwrap();
    docs.update(
        &created.id,
        Some("Desktop Original"),
        Some("<p>Created on desktop</p>"),
        "",
        Some(&v0),
    )
    .unwrap();
    docs.append_chat(&created.id, &[ChatTurn::now("user", "Polish summary")])
        .unwrap();

    let folders = FolderIndex::new(root).unwrap();
    let folder = folders.create(None, "Drafts").unwrap();
    folders.assign(&created.id, Some(&folder.id)).unwrap();

    // 2. Open the exact same profile directory via FsBlobStore + papyrus_core::stores.
    futures::executor::block_on(async {
        let blob_store = Arc::new(FsBlobStore::new(root));

        let core_prefs = BlobUiPreferencesStore::new(blob_store.clone());
        let prefs_snap = core_prefs.read_all().await.unwrap();
        assert_eq!(
            prefs_snap
                .value
                .get("papyrus-library-workspace")
                .map(String::as_str),
            Some("cards")
        );

        let core_tools = BlobToolSettingsStore::new(blob_store.clone());
        let tools_snap = core_tools.get().await.unwrap();
        assert_eq!(tools_snap.value.illustrations.enabled, Some(true));
        assert!(!tools_snap.value.cloud_uploads.auto_approve);

        let core_shield = BlobShieldChoicesStore::new(blob_store.clone());
        let shield_snap = core_shield.load_all().await.unwrap();
        assert_eq!(
            shield_snap.value.get("doc-sample"),
            Some(&CoreShieldChoice::ReplaceAll)
        );

        let core_folders = BlobFolderStore::new(blob_store.clone());
        let folders_snap = core_folders.read().await.unwrap();
        assert_eq!(folders_snap.value.folders.len(), 1);
        assert_eq!(folders_snap.value.folders[0].name, "Drafts");
        assert_eq!(
            folders_snap
                .value
                .assignments
                .get(&created.id)
                .map(String::as_str),
            Some(folder.id.as_str())
        );

        let core_docs = BlobDocumentStore::new(blob_store.clone(), "documents");
        let core_doc = core_docs.read(&created.id).await.unwrap();
        assert_eq!(core_doc.meta.title, "Desktop Original");
        assert!(core_doc.body_html.contains("Created on desktop"));
        let chat = core_docs.read_chat(&created.id).await.unwrap();
        assert_eq!(chat.value.len(), 1);
        assert_eq!(chat.value[0].text, "Polish summary");

        // 3. Mutate back through core stores and confirm desktop stores read the updates cleanly.
        core_prefs
            .set(
                prefs_snap.version.as_deref(),
                "papyrus-library-workspace",
                Some("list".into()),
            )
            .await
            .unwrap();
        let next_tools = CoreToolSettings::default();
        core_tools
            .put_if_match(tools_snap.version.as_deref(), &next_tools)
            .await
            .unwrap();
        core_shield
            .set_document_choice(
                shield_snap.version.as_deref(),
                "doc-sample",
                Some(CoreShieldChoice::KeepNames),
            )
            .await
            .unwrap();
        let mut next_folders = folders_snap.value;
        next_folders.folders[0].name = "Published Drafts".into();
        core_folders
            .write_if_match(folders_snap.version.as_deref(), &next_folders)
            .await
            .unwrap();

        let mut next_meta = core_doc.meta.clone();
        next_meta.title = "Updated Via Core".into();
        core_docs
            .update_if_match(
                &next_meta,
                "<p>Edited via BlobStore</p>",
                "",
                &core_doc.meta_version,
                &core_doc.html_version,
            )
            .await
            .unwrap();
    });

    // Desktop readers reflect core mutations with zero sidecar files or migrations.
    assert_eq!(
        UiPreferenceStore::open(root)
            .all()
            .unwrap()
            .get("papyrus-library-workspace")
            .map(String::as_str),
        Some("list")
    );
    let desktop_tools = ToolSettingsStore::open(root).get().unwrap();
    assert_eq!(desktop_tools.illustrations.enabled, None);
    assert!(desktop_tools.cloud_uploads.auto_approve);
    assert_eq!(
        desktop_shield::document_choice(root, "doc-sample").unwrap(),
        Some(Choice::KeepNames)
    );
    let reloaded_folders = FolderIndex::new(root).unwrap();
    assert_eq!(
        reloaded_folders.folder(&folder.id).unwrap().unwrap().name,
        "Published Drafts"
    );
    let reloaded_doc = docs.read(&created.id).unwrap();
    assert_eq!(reloaded_doc.meta.title, "Updated Via Core");
    assert!(reloaded_doc.body_html.contains("Edited via BlobStore"));
    assert!(!root.join("ui-preferences.json.etag").exists());
    assert!(!root
        .join("documents")
        .join(&created.id)
        .join("meta.json.etag")
        .exists());
}

/// CONFORMANCE: REQ-PAP-443 / UT-PAP-1143
/// COUNTEREXAMPLE: Resuming an interrupted turn invokes `apply_tool` again for
/// an already-applied `idempotency_key`, ignores a `BlobStore` `request_stop`,
/// or accepts a decision for the wrong `decision_id`.
#[test]
fn ut_pap_1143_durable_turn_step_persistence_idempotent_resume_stop_and_decisions() {
    struct ScriptedResumeDriver {
        mode: &'static str,
        step1_hits: Arc<AtomicUsize>,
        step2_hits: Arc<AtomicUsize>,
        store_for_stop: Option<(Arc<dyn BlobStore>, String, String)>,
    }

    #[async_trait::async_trait]
    impl TurnStepDriver for ScriptedResumeDriver {
        async fn next_action(&self, state: &DurableTurnState) -> Result<StepAction, String> {
            match self.mode {
                "crash_after_step_1" => {
                    if !has_applied_step(state, "step-1-key") {
                        Ok(StepAction::ApplyTool {
                            call_id: "call-1".into(),
                            tool_name: "replace_section".into(),
                            arguments: serde_json::json!({"section": "intro"}),
                            idempotency_key: "step-1-key".into(),
                            continuation: Some(serde_json::json!({"resp": "r1"})),
                        })
                    } else {
                        Err("simulated crash after step 1".into())
                    }
                }
                "resume_and_finish" => {
                    // Explicitly prove duplicate idempotency_key is ignored if emitted on resume:
                    if state.steps.iter().all(|s| {
                        s.tool_name == "replace_section" && s.idempotency_key == "step-1-key"
                    }) {
                        Ok(StepAction::ApplyTool {
                            call_id: "call-1-dup".into(),
                            tool_name: "replace_section".into(),
                            arguments: serde_json::json!({"section": "intro"}),
                            idempotency_key: "step-1-key".into(),
                            continuation: Some(serde_json::json!({"resp": "r1"})),
                        })
                    } else if !has_applied_step(state, "step-2-key") {
                        Ok(StepAction::ApplyTool {
                            call_id: "call-2".into(),
                            tool_name: "replace_section".into(),
                            arguments: serde_json::json!({"section": "closing"}),
                            idempotency_key: "step-2-key".into(),
                            continuation: Some(serde_json::json!({"resp": "r2"})),
                        })
                    } else {
                        Ok(StepAction::Finish {
                            text: "Both edits finished cleanly.".into(),
                        })
                    }
                }
                "stop_after_step_1" => {
                    if !has_applied_step(state, "stop-step-1") {
                        Ok(StepAction::ApplyTool {
                            call_id: "call-stop-1".into(),
                            tool_name: "edit".into(),
                            arguments: serde_json::json!({}),
                            idempotency_key: "stop-step-1".into(),
                            continuation: None,
                        })
                    } else {
                        if let Some((store, doc_id, turn_id)) = &self.store_for_stop {
                            let turn_store = DurableTurnStore::new(store.clone());
                            turn_store
                                .request_stop(doc_id, turn_id, "2026-12-01T20:10:02Z")
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        Ok(StepAction::ApplyTool {
                            call_id: "call-stop-2".into(),
                            tool_name: "edit".into(),
                            arguments: serde_json::json!({}),
                            idempotency_key: "stop-step-2".into(),
                            continuation: None,
                        })
                    }
                }
                "decision_flow" => {
                    let decided = state
                        .pending_decision
                        .as_ref()
                        .and_then(|d| d.resolved.as_ref())
                        .is_some();
                    if !decided {
                        Ok(StepAction::NeedDecision(PendingDecision {
                            decision_id: "dec-1".into(),
                            kind: "downgrade_confirm".into(),
                            prompt: "Proceed?".into(),
                            options: vec!["allow".into(), "cancel".into()],
                            resolved: None,
                        }))
                    } else {
                        Ok(StepAction::Finish {
                            text: "Continued after decision.".into(),
                        })
                    }
                }
                other => Err(format!("unknown mode {other}")),
            }
        }

        async fn apply_tool(
            &self,
            _state: &DurableTurnState,
            _call_id: &str,
            _tool_name: &str,
            _arguments: &serde_json::Value,
            idempotency_key: &str,
        ) -> Result<ToolExecutionOutcome, String> {
            match idempotency_key {
                "step-1-key" | "stop-step-1" => {
                    self.step1_hits.fetch_add(1, Ordering::SeqCst);
                    Ok(ToolExecutionOutcome {
                        document_version_after: Some("\"doc-v1\"".into()),
                        result: Some(serde_json::json!({"edited": 1})),
                        assistant_note: None,
                    })
                }
                "step-2-key" | "stop-step-2" => {
                    self.step2_hits.fetch_add(1, Ordering::SeqCst);
                    Ok(ToolExecutionOutcome {
                        document_version_after: Some("\"doc-v2\"".into()),
                        result: Some(serde_json::json!({"edited": 2})),
                        assistant_note: None,
                    })
                }
                other => Err(format!("unexpected tool key {other}")),
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let blob_store: Arc<dyn BlobStore> = Arc::new(FsBlobStore::new(dir.path()));

    futures::executor::block_on(async {
        let store = DurableTurnStore::new(blob_store.clone());

        // 1. Crash/reload recovery skips already-applied step-1-key and executes step 2 once.
        let step1_hits = Arc::new(AtomicUsize::new(0));
        let step2_hits = Arc::new(AtomicUsize::new(0));
        store
            .start_turn(
                "doc-resume",
                "turn-resume",
                "openai",
                "gpt-5",
                "Edit intro and closing",
                8,
                "2026-12-01T20:00:00Z",
            )
            .await
            .unwrap();
        let crashed_runner = DurableTurnRunner::new(blob_store.clone());
        let failed = crashed_runner
            .run_until_pause_or_done(
                "doc-resume",
                "turn-resume",
                &ScriptedResumeDriver {
                    mode: "crash_after_step_1",
                    step1_hits: step1_hits.clone(),
                    step2_hits: step2_hits.clone(),
                    store_for_stop: None,
                },
                "2026-12-01T20:00:01Z",
            )
            .await
            .unwrap();
        assert_eq!(failed.status, TurnStatus::Failed);
        assert_eq!(step1_hits.load(Ordering::SeqCst), 1);

        // Reset status to Running (as recovery handler does on restart) and run Runner #2.
        let raw_key = "documents/doc-resume/turns/turn-resume/state.json";
        let snap = blob_store.get(raw_key).await.unwrap().unwrap();
        let mut recovered: DurableTurnState = serde_json::from_slice(&snap.bytes).unwrap();
        recovered.status = TurnStatus::Running;
        recovered.error_message = None;
        blob_store
            .put_if_match(
                raw_key,
                Some(&snap.version),
                &serde_json::to_vec(&recovered).unwrap(),
            )
            .await
            .unwrap();

        let runner2 = DurableTurnRunner::new(blob_store.clone());
        let completed = runner2
            .run_until_pause_or_done(
                "doc-resume",
                "turn-resume",
                &ScriptedResumeDriver {
                    mode: "resume_and_finish",
                    step1_hits: step1_hits.clone(),
                    step2_hits: step2_hits.clone(),
                    store_for_stop: None,
                },
                "2026-12-01T20:00:02Z",
            )
            .await
            .unwrap();
        assert_eq!(completed.status, TurnStatus::Completed);
        assert_eq!(
            step1_hits.load(Ordering::SeqCst),
            1,
            "step 1 must never re-execute"
        );
        assert_eq!(
            step2_hits.load(Ordering::SeqCst),
            1,
            "step 2 must execute once"
        );
        assert_eq!(
            completed.final_text.as_deref(),
            Some("Both edits finished cleanly.")
        );

        // 2. Store-backed Stop halts before applying step 2.
        let stop_step1 = Arc::new(AtomicUsize::new(0));
        let stop_step2 = Arc::new(AtomicUsize::new(0));
        store
            .start_turn(
                "doc-stop",
                "turn-stop",
                "anthropic",
                "claude",
                "Stop midway",
                8,
                "2026-12-01T20:10:00Z",
            )
            .await
            .unwrap();
        let stop_runner = DurableTurnRunner::new(blob_store.clone());
        let stopped = stop_runner
            .run_until_pause_or_done(
                "doc-stop",
                "turn-stop",
                &ScriptedResumeDriver {
                    mode: "stop_after_step_1",
                    step1_hits: stop_step1.clone(),
                    step2_hits: stop_step2.clone(),
                    store_for_stop: Some((
                        blob_store.clone(),
                        "doc-stop".into(),
                        "turn-stop".into(),
                    )),
                },
                "2026-12-01T20:10:03Z",
            )
            .await
            .unwrap();
        assert_eq!(stopped.status, TurnStatus::Stopped);
        assert!(stopped.stop_requested);
        assert_eq!(stop_step1.load(Ordering::SeqCst), 1);
        assert_eq!(stop_step2.load(Ordering::SeqCst), 0);

        // 3. Decision pause refuses mismatched decision_id and resumes on match.
        store
            .start_turn(
                "doc-dec",
                "turn-dec",
                "gemini",
                "gemini-2.5-pro",
                "Ask consent",
                8,
                "2026-12-01T20:20:00Z",
            )
            .await
            .unwrap();
        let dec_runner = DurableTurnRunner::new(blob_store.clone());
        let dec_driver = ScriptedResumeDriver {
            mode: "decision_flow",
            step1_hits: Arc::new(AtomicUsize::new(0)),
            step2_hits: Arc::new(AtomicUsize::new(0)),
            store_for_stop: None,
        };
        let paused = dec_runner
            .run_until_pause_or_done("doc-dec", "turn-dec", &dec_driver, "2026-12-01T20:20:01Z")
            .await
            .unwrap();
        assert_eq!(paused.status, TurnStatus::WaitingDecision);

        let wrong_res = store
            .submit_decision(
                "doc-dec",
                "turn-dec",
                "wrong-id",
                DecisionResolution {
                    choice: "allow".into(),
                    note: None,
                    recorded_at: "2026-12-01T20:20:02Z".into(),
                },
                "2026-12-01T20:20:02Z",
            )
            .await;
        assert!(matches!(
            wrong_res,
            Err(CoreStoreError::PreconditionFailed { .. })
        ));

        let resumed_state = store
            .submit_decision(
                "doc-dec",
                "turn-dec",
                "dec-1",
                DecisionResolution {
                    choice: "allow".into(),
                    note: Some("approved".into()),
                    recorded_at: "2026-12-01T20:20:03Z".into(),
                },
                "2026-12-01T20:20:03Z",
            )
            .await
            .unwrap();
        assert_eq!(resumed_state.value.status, TurnStatus::Running);

        let after_decision = dec_runner
            .run_until_pause_or_done("doc-dec", "turn-dec", &dec_driver, "2026-12-01T20:20:04Z")
            .await
            .unwrap();
        assert_eq!(after_decision.status, TurnStatus::Completed);
        assert_eq!(
            after_decision.final_text.as_deref(),
            Some("Continued after decision.")
        );
    });
}

/// CONFORMANCE: REQ-PAP-443 / UT-PAP-1144
/// COUNTEREXAMPLE: Tailing from a saved cursor repeats an already-delivered
/// event or skips a cursor, `active_turn_id` stays stuck after turn completion,
/// or corrupt `state.json`/`events.jsonl` silently returns empty state.
#[test]
fn ut_pap_1144_durable_turn_cursor_event_tailing_and_corrupt_refusal() {
    let mem: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());
    let store = DurableTurnStore::new(mem.clone());

    futures::executor::block_on(async {
        let started = store
            .start_turn(
                "doc-tail",
                "turn-tail-1",
                "xai",
                "grok",
                "Tail me",
                4,
                "2026-12-01T21:00:00Z",
            )
            .await
            .unwrap();
        assert_eq!(
            store
                .get_active("doc-tail")
                .await
                .unwrap()
                .value
                .active_turn_id
                .as_deref(),
            Some("turn-tail-1")
        );

        let tail_1 = store
            .tail_events("doc-tail", "turn-tail-1", 0)
            .await
            .unwrap();
        assert_eq!(tail_1.events.len(), 1);
        assert_eq!(tail_1.events[0].cursor, 1);
        assert_eq!(tail_1.events[0].kind, TurnEventKind::TurnStarted);
        assert_eq!(tail_1.next_cursor, 1);
        assert!(!tail_1.terminal);

        let v = started.version.unwrap();
        let finished = store
            .finish_turn(
                "doc-tail",
                "turn-tail-1",
                &v,
                TurnStatus::Completed,
                Some("Done!".into()),
                None,
                "2026-12-01T21:00:05Z",
            )
            .await
            .unwrap();
        assert_eq!(finished.value.status, TurnStatus::Completed);

        // Active cleared, recent kept.
        let active_after = store.get_active("doc-tail").await.unwrap().value;
        assert_eq!(active_after.active_turn_id, None);
        assert_eq!(
            active_after.recent_turn_ids,
            vec!["turn-tail-1".to_string()]
        );

        // Tailing from cursor 1 yields strictly cursors 2 and 3 with no duplicates.
        let tail_2 = store
            .tail_events("doc-tail", "turn-tail-1", tail_1.next_cursor)
            .await
            .unwrap();
        assert_eq!(
            tail_2.events.iter().map(|e| e.cursor).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(tail_2.events[0].kind, TurnEventKind::TextDelta);
        assert_eq!(tail_2.events[1].kind, TurnEventKind::TurnCompleted);
        assert!(tail_2.terminal);
        assert_eq!(tail_2.next_cursor, 3);

        // Tailing at next_cursor yields zero events.
        let tail_3 = store
            .tail_events("doc-tail", "turn-tail-1", tail_2.next_cursor)
            .await
            .unwrap();
        assert!(tail_3.events.is_empty());
        assert_eq!(tail_3.next_cursor, 3);

        // Corrupt events.jsonl fails closed.
        let ev_key = "documents/doc-tail/turns/turn-tail-1/events.jsonl";
        let ev_obj = mem.get(ev_key).await.unwrap().unwrap();
        mem.put_if_match(ev_key, Some(&ev_obj.version), b"{bad jsonl line\n")
            .await
            .unwrap();
        assert!(matches!(
            store.tail_events("doc-tail", "turn-tail-1", 0).await,
            Err(CoreStoreError::Corrupt(_))
        ));

        // Corrupt state.json fails closed.
        let st_key = "documents/doc-tail/turns/turn-tail-1/state.json";
        let st_obj = mem.get(st_key).await.unwrap().unwrap();
        mem.put_if_match(st_key, Some(&st_obj.version), b"{corrupt state")
            .await
            .unwrap();
        assert!(matches!(
            store.get_state("doc-tail", "turn-tail-1").await,
            Err(CoreStoreError::Corrupt(_))
        ));
    });
}

/// CONFORMANCE: REQ-PAP-446 / UT-PAP-1153
/// COUNTEREXAMPLE: `plan_index_hydration` pulls large bodies eagerly or leaks
/// `provider-keys` when opted out, `build_conflict_copy` overwrites
/// `original_id`, or `open_sync_record` accepts ciphertext from another key.
#[test]
fn ut_pap_1153_portable_sync_hydration_conflict_and_crypto() {
    use crate::library_vault::sync::{
        build_conflict_copy, open_sync_record, open_sync_record_v3, plan_index_hydration,
        seal_sync_record, seal_sync_record_v3, sync_body_hash, verify_linked_body_hash,
        ProviderKeySyncPolicy, SyncRecordDescriptor, SyncRecordKind, SYNC_RECORD_MAGIC_V3,
    };

    let remote = vec![
        SyncRecordDescriptor {
            key: "index".into(),
            revision: "rev-idx".into(),
            kind: SyncRecordKind::Index,
            size: 512,
            updated_ms: 100,
            updated_by: "mac".into(),
            deleted: false,
        },
        SyncRecordDescriptor {
            key: "doc/doc-1/body".into(),
            revision: "rev-body".into(),
            kind: SyncRecordKind::DocBody,
            size: 1_048_576,
            updated_ms: 100,
            updated_by: "mac".into(),
            deleted: false,
        },
        SyncRecordDescriptor {
            key: "provider-keys".into(),
            revision: "rev-pk".into(),
            kind: SyncRecordKind::ProviderKeys,
            size: 256,
            updated_ms: 100,
            updated_by: "mac".into(),
            deleted: false,
        },
    ];
    let plan_on = plan_index_hydration(
        &remote,
        &BTreeMap::new(),
        ProviderKeySyncPolicy { enabled: true },
    );
    assert_eq!(plan_on.immediate_pull, vec!["index", "provider-keys"]);
    assert_eq!(plan_on.lazy_available, vec!["doc/doc-1/body"]);

    let plan_off = plan_index_hydration(
        &remote,
        &BTreeMap::new(),
        ProviderKeySyncPolicy { enabled: false },
    );
    assert_eq!(plan_off.immediate_pull, vec!["index"]);

    let copy = build_conflict_copy("doc-1", "Book Draft", "MacBook Pro", "2026-12-02", "abcd");
    assert_ne!(copy.doc_id, "doc-1");
    assert_eq!(
        copy.title,
        "Book Draft (conflict from MacBook Pro, 2026-12-02)"
    );

    let key = [9u8; 32];
    let nonce = [3u8; 12];
    let sealed = seal_sync_record_v3(&key, "acct-1", "doc/doc-1/meta", 2, &nonce, b"{}").unwrap();
    assert_eq!(&sealed[..4], SYNC_RECORD_MAGIC_V3);
    assert_eq!(
        open_sync_record_v3(&key, "acct-1", "doc/doc-1/meta", 2, &sealed)
            .unwrap()
            .plaintext,
        b"{}"
    );
    assert!(open_sync_record(&key, "acct-1", "doc/doc-2/meta", &sealed).is_err());
    assert!(open_sync_record_v3(&key, "acct-1", "doc/doc-1/meta", 3, &sealed).is_err());
    let s1 = seal_sync_record(&key, "acct-1", "doc/doc-1/meta", &nonce, b"{}").unwrap();
    assert!(open_sync_record_v3(&key, "acct-1", "doc/doc-1/meta", 2, &s1).is_err());
    let body_hash = sync_body_hash(b"<p>ok</p>");
    assert!(verify_linked_body_hash(Some(&body_hash), b"<p>ok</p>").is_ok());
    assert!(verify_linked_body_hash(Some(&body_hash), b"<p>stale</p>").is_err());
}
