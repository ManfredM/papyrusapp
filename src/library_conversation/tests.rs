use super::*;
use crate::authoring::{content::ConversationContentAdapter, turn::ConversationDomain};
use crate::llm::ToolCall;
async fn environment() -> (tempfile::TempDir, crate::api::AppState) {
    let dir = tempfile::tempdir().unwrap();
    let identities = Arc::new(
        crate::identities::IdentityRegistry::start(
            dir.path(),
            crate::identities::Transport::Disabled,
        )
        .await
        .unwrap(),
    );
    let state = crate::api::AppState {
        identities,
        document_owner: None,
        conversation_identity: None,
        designs: Arc::new(
            crate::designs::DesignCatalog::load(std::path::Path::new("designs")).unwrap(),
        ),
        plugins: Arc::new(crate::plugins::service::PluginService::open(dir.path())),
        token: Arc::new(crate::security::SessionToken::generate()),
        models: Arc::new(crate::model_registry::ModelRegistry::fixed(Vec::new())),
        strict_html: false,
        search: Arc::new(crate::local_search::SearchLimits::shipped()),
        canvas_inspect: Arc::new(crate::canvas_inspect::CanvasInspectStore::new()),
        document_screenshot: Arc::new(crate::document_screenshot::DocumentScreenshotStore::new()),
        loop_continuations: Arc::new(crate::tool_loop_continuation::LoopContinuationStore::new()),
        user_questions: Arc::new(crate::authoring::questions::UserQuestionStore::new()),
        speech: crate::speech::acquire::shared_state(),
        speech_engine: Arc::new(crate::llm::speech::SpeechEngine::native()),
        dictation_tickets: Arc::new(crate::security::DictationTickets::new()),
        force_first_open_guide: false,
        first_open_session_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        helpers: crate::helpers::HelperOrchestrator::new(),
        protected_library: None,
    };
    (dir, state)
}
async fn call(session: &session::LibrarySession, name: &str, args: Value) -> Value {
    let (text, _) = session
        .dispatch(&ToolCall {
            id: "call".into(),
            name: name.into(),
            arguments: args,
            meta: None,
        })
        .await
        .unwrap();
    serde_json::from_str(&text).unwrap()
}
fn fields(result: &Value) {
    let mut keys = result
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort();
    let mut required = vec![
        "operation",
        "status",
        "identity_ref",
        "document_id",
        "source_id",
        "created_id",
        "revision",
        "folder_id",
        "archived",
        "destination",
        "reason",
    ];
    required.sort();
    assert_eq!(keys, required);
}
fn current(
    runtime: &crate::identities::IdentityRuntime,
    operation: &str,
    status: &str,
    id: &str,
    source: Option<&str>,
    created: bool,
) -> Value {
    let doc = runtime.store.read(id).unwrap();
    json!({"operation":operation,"status":status,"identity_ref":runtime.fingerprint,"document_id":id,"source_id":source,"created_id":if created{Some(id)}else{None},"revision":crate::store::VersionToken::derive(&doc.meta,&doc.body_html).encode(),"folder_id":runtime.folders.folder_for(id).unwrap(),"archived":doc.meta.archived,"destination":null,"reason":null})
}

async fn admitted_call(
    store: &LibraryConversationStore,
    view: &View,
    session: &Arc<session::LibrarySession>,
    name: &str,
    args: Value,
) -> Value {
    if name != "open_library_document" {
        return call(session, name, args).await;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    session.attach_events(tx);
    let mut action = {
        let session = session.clone();
        tokio::spawn(async move { call(&session, "open_library_document", args).await })
    };
    let request = tokio::select! {
        result = &mut action => return result.unwrap(),
        request = rx.recv() => request.unwrap(),
    };
    assert_eq!(request["binding_generation"], view.binding_generation);
    assert_eq!(request["workspace_id"], view.id);
    store
        .navigation_decision(
            &view.id,
            request["request_id"].as_str().unwrap(),
            view.binding_generation,
            true,
            String::new(),
        )
        .unwrap();
    action.await.unwrap()
}

// Unix-only: this test simulates the failure by changing Unix file
// permissions, which Windows does not have (issue #1169 ports it).
#[cfg(unix)]
#[tokio::test]
async fn ut_pap_654_all_durable_journal_and_source_write_boundaries() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: journal/source failure mutates an unrecorded package,
    // leaks a new ID, loses history or cannot replay the exact effect after reopen.
    use std::os::unix::fs::PermissionsExt;
    for boundary in ["journal", "source"] {
        for operation in [
            "create",
            "clone",
            "archive",
            "unarchive",
            "move",
            "delete",
            "open",
        ] {
            if boundary == "source" && matches!(operation, "create" | "clone" | "open") {
                continue;
            }
            let (_dir, state) = environment().await;
            let runtime = state.identities.current();
            let meta = runtime
                .store
                .create("Recovery source", "plain", "")
                .unwrap();
            runtime.store.update(&meta.id, None, Some("<h1>Preserved recovery source</h1><script type=\"application/json\">{\"value\":42}</script>"), "", None).unwrap();
            runtime
                .store
                .append_chat(
                    &meta.id,
                    &[crate::store::ChatTurn::now(
                        "user",
                        "Preserved source conversation",
                    )],
                )
                .unwrap();
            if matches!(operation, "unarchive" | "delete") {
                runtime.store.set_archived(&meta.id, true, None).unwrap();
            }
            let before = runtime.store.read(&meta.id).unwrap();
            let html = runtime.store.standalone_html(&meta.id).unwrap();
            let history = runtime.store.read_chat(&meta.id).unwrap();
            let folder = runtime
                .folders
                .create(None, "Recovery destination")
                .unwrap();
            let store = runtime.library_conversation.clone();
            let view = store.open().unwrap();
            let session = store
                .begin(state.clone(), &view.id, view.binding_generation)
                .unwrap();
            let name = format!(
                "{}_library_document",
                if operation == "unarchive" {
                    "archive"
                } else {
                    operation
                }
            );
            let args = if operation == "create" {
                json!({"operation_key":"write-boundary","identity_ref":runtime.fingerprint,"title":"Recovery creation","html":"<p>Complete new source</p>","folder_id":folder.id})
            } else {
                let mut args = json!({"operation_key":"write-boundary","identity_ref":runtime.fingerprint,"document_id":meta.id,"expected_revision":runtime.store.version_token(&meta.id).unwrap().encode()});
                if matches!(operation, "archive" | "unarchive") {
                    args["archived"] = json!(operation == "archive");
                }
                if matches!(operation, "move" | "clone") {
                    args["folder_id"] = json!(folder.id);
                }
                args
            };
            let path = if boundary == "journal" {
                store.root.clone()
            } else if operation == "move" {
                runtime
                    .profile_dir
                    .join(crate::library_folders::FILE_NAME)
                    .with_extension("records")
            } else if operation == "delete" {
                runtime.store.dir(&meta.id).parent().unwrap().to_path_buf()
            } else {
                runtime.store.dir(&meta.id)
            };
            let permissions = std::fs::metadata(&path).unwrap().permissions();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500)).unwrap();
            let refused = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                admitted_call(&store, &view, &session, &name, args.clone()),
            )
            .await
            .unwrap_or_else(|_| panic!("{operation}/{boundary} refusal did not settle"));
            std::fs::set_permissions(&path, permissions).unwrap();
            let short = if operation == "unarchive" {
                "archive"
            } else {
                operation
            };
            let mut expected = if operation == "create" {
                json!({"operation":short,"status":"refused","identity_ref":runtime.fingerprint,"document_id":null,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":null})
            } else {
                current(
                    &runtime,
                    short,
                    "refused",
                    &meta.id,
                    (operation == "clone").then_some(meta.id.as_str()),
                    false,
                )
            };
            assert!(
                refused["reason"].as_str().is_some_and(|r| !r.is_empty()),
                "{operation}/{boundary}: {refused}"
            );
            expected["reason"] = refused["reason"].clone();
            assert_eq!(refused, expected, "{operation}/{boundary}");
            fields(&refused);
            assert_eq!(runtime.store.list().unwrap().len(), 1);
            let after = runtime.store.read(&meta.id).unwrap();
            assert_eq!(after.meta, before.meta);
            assert_eq!(after.body_html, before.body_html);
            assert_eq!(after.source_html, before.source_html);
            assert_eq!(runtime.store.standalone_html(&meta.id).unwrap(), html);
            assert_eq!(runtime.store.read_chat(&meta.id).unwrap(), history);
            assert_eq!(runtime.folders.folder_for(&meta.id).unwrap(), None);
            if boundary == "journal" {
                assert!(!store
                    .require(&view.id)
                    .unwrap()
                    .operations
                    .contains_key("write-boundary"));
            }
            drop(session);
            let reopened = Arc::new(LibraryConversationStore::new(
                &runtime.profile_dir,
                &runtime.fingerprint,
            ));
            let next = reopened.open().unwrap();
            let session = reopened
                .begin(state.clone(), &next.id, next.binding_generation)
                .unwrap();
            let applied = tokio::time::timeout(
                std::time::Duration::from_secs(30),
                admitted_call(&reopened, &next, &session, &name, args.clone()),
            )
            .await
            .unwrap_or_else(|_| panic!("{operation}/{boundary} retry did not settle"));
            let target = if matches!(operation, "create" | "clone") {
                applied["created_id"].as_str().unwrap()
            } else {
                &meta.id
            };
            let mut expected = if operation == "delete" {
                json!({"operation":"delete","status":"applied","identity_ref":runtime.fingerprint,"document_id":meta.id,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":null})
            } else {
                current(
                    &runtime,
                    short,
                    "applied",
                    target,
                    (operation == "clone").then_some(meta.id.as_str()),
                    matches!(operation, "create" | "clone"),
                )
            };
            if operation == "open" {
                expected["destination"] = json!({"kind":"document","identity_ref":runtime.fingerprint,"document_id":meta.id,"read_only":false});
            }
            assert_eq!(applied, expected, "{operation}/{boundary}");
            assert!(reopened.require(&next.id).unwrap().operations["write-boundary"].settled);
            assert_eq!(
                runtime.store.list().unwrap().len(),
                if operation == "delete" {
                    0
                } else if matches!(operation, "create" | "clone") {
                    2
                } else {
                    1
                }
            );
            if operation != "open" {
                assert_eq!(call(&session, &name, args).await, applied);
            }
        }
    }
}

#[tokio::test]
async fn ut_pap_654_restart_after_effect_before_journal_settlement() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: replay of a durable prepared journal duplicates an effect,
    // uses another created ID or bypasses the next Open navigation decision.
    for operation in [
        "create",
        "clone",
        "archive",
        "unarchive",
        "move",
        "delete",
        "open",
    ] {
        let (_dir, state) = environment().await;
        let runtime = state.identities.current();
        let original = runtime
            .store
            .create("Interrupted source", "plain", "")
            .unwrap();
        runtime
            .store
            .update(
                &original.id,
                None,
                Some("<p>Exact durable body</p>"),
                "",
                None,
            )
            .unwrap();
        runtime
            .store
            .append_chat(
                &original.id,
                &[crate::store::ChatTurn::now(
                    "user",
                    "Independent original history",
                )],
            )
            .unwrap();
        if matches!(operation, "unarchive" | "delete") {
            runtime
                .store
                .set_archived(&original.id, true, None)
                .unwrap();
        }
        let folder = runtime
            .folders
            .create(None, "Interrupted destination")
            .unwrap();
        let store = runtime.library_conversation.clone();
        let view = store.open().unwrap();
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let name = format!(
            "{}_library_document",
            if operation == "unarchive" {
                "archive"
            } else {
                operation
            }
        );
        let args = if operation == "create" {
            json!({"operation_key":"effect-crash","identity_ref":runtime.fingerprint,"title":"Durable creation","html":"<p>Complete creation</p>","folder_id":folder.id})
        } else {
            let mut args = json!({"operation_key":"effect-crash","identity_ref":runtime.fingerprint,"document_id":original.id,"expected_revision":runtime.store.version_token(&original.id).unwrap().encode()});
            if matches!(operation, "archive" | "unarchive") {
                args["archived"] = json!(operation == "archive");
            }
            if matches!(operation, "move" | "clone") {
                args["folder_id"] = json!(folder.id);
            }
            args
        };
        let applied = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            admitted_call(&store, &view, &session, &name, args.clone()),
        )
        .await
        .unwrap_or_else(|_| panic!("{operation} initial effect did not settle"));
        assert_eq!(applied["status"], "applied");
        fields(&applied);
        let documents = runtime.store.list().unwrap();
        let mut content = Vec::new();
        for doc in &documents {
            content.push((
                doc.id.clone(),
                runtime.store.standalone_html(&doc.id).unwrap(),
                runtime.store.read_chat(&doc.id).unwrap(),
                runtime.folders.folder_for(&doc.id).unwrap(),
            ));
        }
        // Persist precisely the record that exists when the source effect succeeds
        // but the final journal write has not. No production fault seam is used.
        store
            .update_conversation(&view.id, |record| {
                record.operations.get_mut("effect-crash").unwrap().settled = false;
                Ok(())
            })
            .unwrap();
        drop(session);
        let reopened = Arc::new(LibraryConversationStore::new(
            &runtime.profile_dir,
            &runtime.fingerprint,
        ));
        let next = reopened.open().unwrap();
        let session = reopened
            .begin(state.clone(), &next.id, next.binding_generation)
            .unwrap();
        let recovered = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            admitted_call(&reopened, &next, &session, &name, args),
        )
        .await
        .unwrap_or_else(|_| panic!("{operation} prepared effect retry did not settle"));
        assert_eq!(recovered, applied, "{operation}");
        assert!(reopened.require(&next.id).unwrap().operations["effect-crash"].settled);
        assert_eq!(runtime.store.list().unwrap(), documents);
        for (id, html, history, folder) in content {
            assert_eq!(runtime.store.standalone_html(&id).unwrap(), html);
            assert_eq!(runtime.store.read_chat(&id).unwrap(), history);
            assert_eq!(runtime.folders.folder_for(&id).unwrap(), folder);
        }
        assert!(reopened.require(&next.id).unwrap().history.is_empty());
    }
}

#[tokio::test]
async fn ut_pap_654_prepared_retry_refuses_changed_source_without_reverting_it() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: an interrupted journal replay applies old authority to
    // a subsequently edited source or replaces a changed created package.
    for operation in ["create", "clone", "archive", "move", "open"] {
        let (_dir, state) = environment().await;
        let runtime = state.identities.current();
        let original = runtime
            .store
            .create("Changed after effect", "plain", "")
            .unwrap();
        let folder = runtime.folders.create(None, "Prepared target").unwrap();
        let store = runtime.library_conversation.clone();
        let view = store.open().unwrap();
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let name = format!("{operation}_library_document");
        let args = if operation == "create" {
            json!({"operation_key":"changed-prepared","identity_ref":runtime.fingerprint,"title":"Prepared creation","html":"<p>Initial source</p>","folder_id":folder.id})
        } else {
            let mut value = json!({"operation_key":"changed-prepared","identity_ref":runtime.fingerprint,"document_id":original.id,"expected_revision":runtime.store.version_token(&original.id).unwrap().encode()});
            if operation == "archive" {
                value["archived"] = json!(true);
            }
            if matches!(operation, "move" | "clone") {
                value["folder_id"] = json!(folder.id);
            }
            value
        };
        let applied = admitted_call(&store, &view, &session, &name, args.clone()).await;
        assert_eq!(applied["status"], "applied");
        let target = applied["document_id"].as_str().unwrap();
        runtime
            .store
            .update(
                target,
                None,
                Some("<h1>Later authoritative content</h1>"),
                "",
                None,
            )
            .unwrap();
        let later = runtime.store.standalone_html(target).unwrap();
        let count = runtime.store.list().unwrap().len();
        store
            .update_conversation(&view.id, |r| {
                r.operations.get_mut("changed-prepared").unwrap().settled = false;
                Ok(())
            })
            .unwrap();
        drop(session);
        let reopened = Arc::new(LibraryConversationStore::new(
            &runtime.profile_dir,
            &runtime.fingerprint,
        ));
        let next = reopened.open().unwrap();
        let session = reopened
            .begin(state.clone(), &next.id, next.binding_generation)
            .unwrap();
        let refused = admitted_call(&reopened, &next, &session, &name, args).await;
        let mut expected = if operation == "create" {
            json!({"operation":"create","status":"refused","identity_ref":runtime.fingerprint,"document_id":null,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":null})
        } else {
            current(
                &runtime,
                operation,
                "refused",
                &original.id,
                (operation == "clone").then_some(original.id.as_str()),
                false,
            )
        };
        assert!(refused["reason"].as_str().is_some_and(|s| !s.is_empty()));
        expected["reason"] = refused["reason"].clone();
        assert_eq!(refused, expected, "{operation}");
        assert_eq!(runtime.store.standalone_html(target).unwrap(), later);
        assert_eq!(runtime.store.list().unwrap().len(), count);
        assert!(!reopened.require(&next.id).unwrap().operations["changed-prepared"].settled);
    }
}
#[tokio::test]
async fn ut_pap_654_stop_waits_for_last_captured_owner_lease() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: Stop returns while a parent/helper retains authority,
    // drops ownership early, loses the wakeup or accepts a foreign workspace.
    use futures::FutureExt;
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    assert!(store.wait_until_idle("lib-foreign").await.is_err());
    store.wait_until_idle(&view.id).await.unwrap();
    let turn = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let helper = turn.helper_snapshot();
    let acknowledgement = store.wait_until_idle(&view.id);
    tokio::pin!(acknowledgement);
    assert!(acknowledgement.as_mut().now_or_never().is_none());
    assert!(store
        .bind(
            &view.id,
            view.binding_generation,
            None,
            String::new(),
            Vec::new(),
            &runtime
        )
        .is_err());
    drop(turn);
    assert!(
        acknowledgement.as_mut().now_or_never().is_none(),
        "helper still retains the captured lease"
    );
    drop(helper);
    acknowledgement.await.unwrap();
    let next = store
        .bind(
            &view.id,
            view.binding_generation,
            None,
            String::new(),
            Vec::new(),
            &runtime,
        )
        .unwrap();
    assert_eq!(next.binding_generation, view.binding_generation + 1);
    let next_turn = store
        .begin(state, &view.id, next.binding_generation)
        .unwrap();
    drop(next_turn);
    store.wait_until_idle(&view.id).await.unwrap();
}

#[tokio::test]
async fn ut_pap_654_settled_lifecycle_scope_and_persistence() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: same-key retry creates another package, a complete stale
    // token mutates content, an off-scope/helper call writes, or results invent
    // IDs/revisions and omit fields. Independent chat/draft/model must survive reopen.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    assert_eq!(
        serde_json::to_value(&view)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(
        (
            view.identity_ref.as_str(),
            view.binding_generation,
            view.folder_id.as_deref(),
            view.query.as_str(),
            view.selected_ids.len(),
            view.model_selection.is_none(),
            view.composer_draft.as_str()
        ),
        (runtime.fingerprint.as_str(), 1, None, "", 0, true, "")
    );
    let a = runtime.folders.create(None, "A").unwrap();
    let b = runtime.folders.create(None, "B").unwrap();
    let child = runtime.folders.create(Some(&a.id), "Nested").unwrap();
    let view = store
        .bind(
            &view.id,
            1,
            Some(a.id.clone()),
            "query is context".into(),
            vec![],
            &runtime,
        )
        .unwrap();
    assert_eq!(view.binding_generation, 2);
    let outside = runtime.store.create("Duplicate", "plain", "").unwrap();
    runtime.folders.assign(&outside.id, Some(&b.id)).unwrap();
    let session = store.begin(state.clone(), &view.id, 2).unwrap();
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: the shared instructions encourage a document-wide stable
    // key, so archive after unarchive collides with the first Archive request.
    assert!(session
        .instructions()
        .contains("new operation_key for each newly requested"));
    assert!(session.instructions().contains("identical retries"));
    let names = [
        "create_library_document",
        "archive_library_document",
        "delete_library_document",
        "move_library_document",
        "clone_library_document",
        "open_library_document",
    ];
    let catalogue = session.tools();
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: Library creation omits shared HTML markup guidance, or a
    // read-only helper receives the create-document writer.
    let create_schema = &catalogue
        .iter()
        .find(|tool| tool.name == "create_library_document")
        .unwrap()
        .parameters;
    let core_html = json!({
        "type": "string",
        "description": crate::authoring::prompt::AUTHORED_HTML_RULE,
    });
    assert!(crate::authoring::prompt::tool_system_prompt()
        .contains(crate::authoring::prompt::AUTHORED_HTML_RULE));
    assert_eq!(create_schema["properties"]["html"], core_html);
    assert_eq!(core_html["type"], "string");
    assert_eq!(
        create_schema["required"],
        json!([
            "operation_key",
            "identity_ref",
            "title",
            "html",
            "folder_id"
        ])
    );
    for clause in [
        "Write structural HTML with real tags",
        "Do not entity-encode a whole fragment",
        "Escape literal text and attribute values only when needed",
        "preserve intentionally encoded HTML examples",
    ] {
        assert!(core_html["description"].as_str().unwrap().contains(clause));
    }
    assert!(!session
        .helper_snapshot()
        .tools()
        .iter()
        .any(|tool| tool.name == "create_library_document"));
    let lifecycle: Vec<_> = catalogue
        .iter()
        .filter(|t| names.contains(&t.name.as_str()))
        .collect();
    assert_eq!(lifecycle.len(), names.len());
    for tool in lifecycle {
        assert!(
            tool.description
                .contains("new operation_key for each newly requested"),
            "{}",
            tool.name
        );
        assert!(
            tool.description.contains("identical retries"),
            "{}",
            tool.name
        );
    }
    assert!(store.open().is_err());
    assert!(store
        .bind(&view.id, 2, None, "".into(), vec![], &runtime)
        .is_err());
    let args = json!({"operation_key":"create-1","identity_ref":runtime.fingerprint,"title":"Duplicate","html":"<h1>Saved text</h1>","folder_id":child.id});
    let created = call(&session, "create_library_document", args.clone()).await;
    fields(&created);
    let id = created["created_id"].as_str().unwrap().to_string();
    assert_eq!(
        created,
        current(&runtime, "create", "applied", &id, None, true)
    );
    assert!(runtime
        .store
        .read(&id)
        .unwrap()
        .body_html
        .contains("Saved text"));
    assert!(runtime.store.read_chat(&id).unwrap().is_empty());
    assert_eq!(
        call(&session, "create_library_document", args.clone()).await,
        created
    );
    assert_eq!(runtime.store.list().unwrap().len(), 2);
    let mut wrong = args.clone();
    wrong["title"] = json!("Wrong");
    let r = call(&session, "create_library_document", wrong).await;
    fields(&r);
    assert_eq!(r["status"], "refused");
    assert!(r["created_id"].is_null());
    assert!(r["revision"].is_null());
    assert!(r["reason"].as_str().unwrap().contains("reused"));
    assert_eq!(
        r,
        json!({"operation":"create","status":"refused","identity_ref":runtime.fingerprint,"document_id":null,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":r["reason"]})
    );
    let inspect = call(&session, "inspect_library", json!({})).await;
    assert_eq!(inspect["documents"].as_array().unwrap().len(), 1);
    assert_eq!(inspect["documents"][0]["meta"]["id"], id);
    assert_eq!(inspect["documents"][0]["revision"], created["revision"]);
    assert_eq!(inspect["documents"][0]["folder_id"], child.id);
    assert_eq!(inspect["binding"], json!(view));
    let read = call(
        &session,
        "read_library_document",
        json!({"identity_ref":runtime.fingerprint,"document_id":id}),
    )
    .await;
    assert_eq!(
        read,
        json!({"document_id":id,"identity_ref":runtime.fingerprint,"title":"Duplicate","html":runtime.store.read(&id).unwrap().body_html,"design":"plain","revision":created["revision"],"archived":false,"immutable":false,"folder_id":child.id})
    );
    let clone=call(&session,"clone_library_document",json!({"operation_key":"clone-1","identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":created["revision"],"folder_id":child.id,"title":"Independent"})).await;
    fields(&clone);
    let clone_id = clone["created_id"].as_str().unwrap().to_string();
    assert_ne!(clone_id, id);
    assert_eq!(
        clone,
        current(&runtime, "clone", "applied", &clone_id, Some(&id), true)
    );
    let clone_doc = runtime.store.read(&clone_id).unwrap();
    assert_eq!(clone_doc.meta.title, "Independent");
    assert_eq!(
        clone_doc.body_html,
        runtime.store.read(&id).unwrap().body_html
    );
    assert_eq!(
        clone_doc
            .meta
            .pedigree
            .as_ref()
            .unwrap()
            .parent
            .as_ref()
            .unwrap()
            .document_id,
        id
    );
    assert!(!clone_doc.meta.immutable);
    assert!(runtime.store.read_chat(&clone_id).unwrap().is_empty());
    for (key, archived, status) in [
        ("archive-1", true, "applied"),
        ("archive-2", true, "unchanged"),
        ("unarchive-1", false, "applied"),
        ("archive-3", true, "applied"),
        ("unarchive-2", false, "applied"),
    ] {
        let before = runtime.store.standalone_html(&id).unwrap();
        let revision = runtime.store.version_token(&id).unwrap().encode();
        let args = json!({"operation_key":key,"identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":revision,"archived":archived});
        let result = call(&session, "archive_library_document", args.clone()).await;
        fields(&result);
        assert_eq!(
            result,
            current(&runtime, "archive", status, &id, None, false)
        );
        assert_eq!(
            call(&session, "archive_library_document", args).await,
            result
        );
        assert_eq!(runtime.store.standalone_html(&id).unwrap(), before);
    }
    let revision = runtime.store.version_token(&id).unwrap().encode();
    for (key, destination, status) in [
        ("move-1", Some(a.id.as_str()), "applied"),
        ("move-2", Some(a.id.as_str()), "unchanged"),
    ] {
        let result=call(&session,"move_library_document",json!({"operation_key":key,"identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":revision,"folder_id":destination})).await;
        fields(&result);
        assert_eq!(result, current(&runtime, "move", status, &id, None, false));
        assert_eq!(runtime.store.version_token(&id).unwrap().encode(), revision);
    }
    let base = json!({"operation_key":"refused","identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":revision,"archived":true});
    for (key, value) in [
        ("document_id", json!(outside.id)),
        ("document_id", json!("../path")),
        ("identity_ref", json!("foreign")),
        ("expected_revision", json!(created["revision"])),
        ("expected_revision", json!("bad-token")),
        ("archived", json!("true")),
        ("unknown", json!(true)),
    ] {
        let mut args = base.clone();
        args[key] = value;
        // The original create token remains valid after a reversible archive pair.
        if key == "expected_revision" && args[key] == created["revision"] {
            let mut token = runtime.store.version_token(&id).unwrap();
            token.title = crate::store::VersionToken::digest("different title");
            args[key] = json!(token.encode());
        }
        let result = call(&session, "archive_library_document", args).await;
        fields(&result);
        assert_eq!(result["status"], "refused");
        assert!(result["created_id"].is_null());
        assert!(!result["reason"].as_str().unwrap().is_empty());
        let target = result["document_id"].as_str();
        let actual = if target == Some(id.as_str()) {
            let mut value = current(&runtime, "archive", "refused", &id, None, false);
            value["reason"] = result["reason"].clone();
            value
        } else {
            json!({"operation":"archive","status":"refused","identity_ref":runtime.fingerprint,"document_id":target,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":result["reason"]})
        };
        assert_eq!(
            result, actual,
            "every refused-result field retains exact permitted scope"
        );
        assert!(!runtime.store.read_meta(&id).unwrap().archived);
    }
    let helper = session.helper_snapshot();
    assert_eq!(helper.tools().len(), 2);
    let (text, failed) = helper
        .domain()
        .dispatch(&ToolCall {
            id: "helper".into(),
            name: "archive_library_document".into(),
            arguments: base.clone(),
            meta: None,
        })
        .await
        .unwrap();
    assert!(failed);
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["status"],
        "refused"
    );
    let delete=call(&session,"delete_library_document",json!({"operation_key":"delete-before-archive","identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":revision})).await;
    fields(&delete);
    assert_eq!(delete["status"], "refused");
    let mut refused_delete = current(&runtime, "delete", "refused", &id, None, false);
    refused_delete["reason"] = delete["reason"].clone();
    assert_eq!(delete, refused_delete);
    assert!(delete["reason"]
        .as_str()
        .unwrap()
        .to_lowercase()
        .contains("archiv"));
    assert!(runtime.store.read_meta(&id).is_ok());
    let archived = call(&session, "archive_library_document", base).await;
    assert_eq!(archived["status"], "applied");
    let args = json!({"operation_key":"delete-1","identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":archived["revision"]});
    let deleted = call(&session, "delete_library_document", args.clone()).await;
    fields(&deleted);
    assert_eq!(
        deleted,
        json!({"operation":"delete","status":"applied","identity_ref":runtime.fingerprint,"document_id":id,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":null})
    );
    assert_eq!(
        call(&session, "delete_library_document", args).await,
        deleted
    );
    assert!(runtime.store.read_meta(&id).is_err());
    assert!(runtime.folders.folder_for(&id).unwrap().is_none());
    assert!(runtime.store.read_meta(&clone_id).is_ok());
    drop(helper);
    drop(session);
    let model: crate::model_selection::ModelChoice =
        serde_json::from_value(serde_json::json!({ "model": "fixture/provider-independent" }))
            .unwrap();
    store
        .preferences(&view.id, Some(model.clone()), Some("Retained draft".into()))
        .unwrap();
    store
        .append_chat(&view.id, &[ChatTurn::now("user", "Library only")])
        .unwrap();
    let reopened = LibraryConversationStore::new(&runtime.profile_dir, &runtime.fingerprint);
    let restored = reopened.open().unwrap();
    assert_eq!(restored.model_selection, Some(model));
    assert_eq!(restored.composer_draft, "Retained draft");
    assert_eq!(restored.folder_id, Some(a.id));
    assert_eq!(restored.binding_generation, 3);
    assert_eq!(
        reopened.read_chat(&view.id).unwrap()[0].text,
        "Library only"
    );
    assert!(runtime.store.read_chat(&clone_id).unwrap().is_empty());
    let reopened = Arc::new(reopened);
    let session = reopened.begin(state, &restored.id, 3).unwrap();
    assert_eq!(
        call(
            &session,
            "create_library_document",
            args_for_create(&runtime.fingerprint, &child.id)
        )
        .await,
        created
    );
    assert_eq!(runtime.store.list().unwrap().len(), 2);
}
fn args_for_create(identity: &str, folder: &str) -> Value {
    json!({"operation_key":"create-1","identity_ref":identity,"title":"Duplicate","html":"<h1>Saved text</h1>","folder_id":folder})
}

#[tokio::test]
async fn ut_pap_654_replayed_open_repeats_admission_and_stop_releases_owner() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: a settled Open skips the next navigation guard or an
    // aborted pending Open keeps the workspace busy and accepts a late reply.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let doc = runtime.store.create("Open retry", "plain", "").unwrap();
    let revision = runtime.store.version_token(&doc.id).unwrap().encode();
    let args = json!({"operation_key":"open-retry","identity_ref":runtime.fingerprint,"document_id":doc.id,"expected_revision":revision});
    let mut original = None;
    for attempt in 0..3 {
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        session.attach_events(tx);
        let task = {
            let session = session.clone();
            let args = args.clone();
            tokio::spawn(async move { call(&session, "open_library_document", args).await })
        };
        let request = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("replayed Open must request admission")
            .unwrap();
        assert!(!task.is_finished());
        let request_id = request["request_id"].as_str().unwrap();
        if attempt == 2 {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            drop(session);
            assert!(store
                .navigation_decision(
                    &view.id,
                    request_id,
                    view.binding_generation,
                    true,
                    String::new()
                )
                .is_err());
            let next = store.open().unwrap();
            assert_eq!(next.binding_generation, view.binding_generation + 1);
        } else {
            store
                .navigation_decision(
                    &view.id,
                    request_id,
                    view.binding_generation,
                    true,
                    String::new(),
                )
                .unwrap();
            let result = task.await.unwrap();
            fields(&result);
            if let Some(original) = &original {
                assert_eq!(&result, original);
            } else {
                original = Some(result.clone());
            }
            assert_eq!(
                session.commit().unwrap()["destination"],
                result["destination"]
            );
            assert_eq!(call(&session,"archive_library_document",json!({"operation_key":"late-retry","identity_ref":runtime.fingerprint,"document_id":doc.id,"expected_revision":revision,"archived":true})).await["status"],"refused");
            assert!(!runtime.store.read_meta(&doc.id).unwrap().archived);
            drop(session);
        }
    }
}

#[tokio::test]
async fn ut_pap_654_open_is_guarded_and_closes_old_mutation_authority() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: Open settles before admission, stale/duplicate replies
    // activate it, or later calls from the old library turn mutate content.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let doc = runtime.store.create("Exact open", "plain", "").unwrap();
    let revision = runtime.store.version_token(&doc.id).unwrap().encode();
    for allowed in [false, true] {
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        session.attach_events(tx);
        let args = json!({"operation_key":if allowed{"open-approved"}else{"open-declined"},"identity_ref":runtime.fingerprint,"document_id":doc.id,"expected_revision":revision});
        let task = {
            let session = session.clone();
            tokio::spawn(async move { call(&session, "open_library_document", args).await })
        };
        let request = rx.recv().await.unwrap();
        assert_eq!(request.as_object().unwrap().len(), 7);
        assert_eq!(request["type"], "library_open_request");
        assert_eq!(request["workspace_id"], view.id);
        assert_eq!(request["document_id"], doc.id);
        assert_eq!(request["identity_ref"], runtime.fingerprint);
        assert_eq!(request["revision"], revision);
        assert_eq!(request["binding_generation"], view.binding_generation);
        assert!(!task.is_finished());
        let id = request["request_id"].as_str().unwrap();
        assert!(store
            .navigation_decision(&view.id, id, view.binding_generation + 1, true, "".into())
            .is_err());
        store
            .navigation_decision(
                &view.id,
                id,
                view.binding_generation,
                allowed,
                if allowed { "" } else { "Author declined" }.into(),
            )
            .unwrap();
        assert!(store
            .navigation_decision(&view.id, id, view.binding_generation, true, "".into())
            .is_err());
        let result = task.await.unwrap();
        fields(&result);
        if allowed {
            let mut expected = current(&runtime, "open", "applied", &doc.id, None, false);
            expected["destination"] = json!({"kind":"document","identity_ref":runtime.fingerprint,"document_id":doc.id,"read_only":false});
            assert_eq!(result, expected);
            assert_eq!(
                session.commit().unwrap(),
                json!({"id":view.id,"binding_generation":view.binding_generation,"destination":expected["destination"]})
            );
            let late=call(&session,"archive_library_document",json!({"operation_key":"late","identity_ref":runtime.fingerprint,"document_id":doc.id,"expected_revision":revision,"archived":true})).await;
            assert_eq!(late["status"], "refused");
            assert!(late["reason"].as_str().unwrap().contains("already opened"));
            session.check_live().unwrap();
        } else {
            assert_eq!(result["status"], "refused");
            assert!(result["destination"].is_null());
            assert_eq!(result["reason"], "Author declined");
        }
        assert!(!runtime.store.read_meta(&doc.id).unwrap().archived);
        drop(session);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ut_pap_654_failed_placement_never_publishes_and_reuses_prepared_id() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: failed create/clone placement leaves a visible root
    // package, reports a created ID, or mints another ID after store reopen.
    for name in ["create_library_document", "clone_library_document"] {
        let (_dir, state) = environment().await;
        let runtime = state.identities.current();
        let original = runtime
            .store
            .create("Preserved source", "plain", "")
            .unwrap();
        runtime
            .store
            .update(
                &original.id,
                None,
                Some("<h1>Preserved source bytes</h1>"),
                "",
                None,
            )
            .unwrap();
        let before = runtime.store.standalone_html(&original.id).unwrap();
        let folder = runtime.folders.create(None, "Destination").unwrap();
        let store = runtime.library_conversation.clone();
        let view = store.open().unwrap();
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let args = if name == "create_library_document" {
            json!({"operation_key":"failed-placement","identity_ref":runtime.fingerprint,"title":"Prepared create","html":"<h1>Complete prepared creation</h1>","folder_id":folder.id})
        } else {
            json!({"operation_key":"failed-placement","identity_ref":runtime.fingerprint,"document_id":original.id,"expected_revision":runtime.store.version_token(&original.id).unwrap().encode(),"title":"Prepared clone","folder_id":folder.id})
        };
        // Keep the folder index readable while refusing new membership pages.
        // Source packages and the durable operation journal remain writable.
        use std::os::unix::fs::PermissionsExt;
        let pages = runtime
            .profile_dir
            .join(crate::library_folders::FILE_NAME)
            .with_extension("records");
        let permissions = std::fs::metadata(&pages).unwrap().permissions();
        std::fs::set_permissions(&pages, std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = call(&session, name, args.clone()).await;
        std::fs::set_permissions(&pages, permissions).unwrap();
        let operation = name.trim_end_matches("_library_document");
        let mut expected = if name == "clone_library_document" {
            current(
                &runtime,
                operation,
                "refused",
                &original.id,
                Some(&original.id),
                false,
            )
        } else {
            json!({"operation":operation,"status":"refused","identity_ref":runtime.fingerprint,"document_id":null,"source_id":null,"created_id":null,"revision":null,"folder_id":null,"archived":null,"destination":null,"reason":null})
        };
        assert!(refused["reason"].as_str().is_some_and(|r| !r.is_empty()));
        expected["reason"] = refused["reason"].clone();
        assert_eq!(refused, expected);
        assert_eq!(
            runtime.store.list().unwrap().len(),
            1,
            "failed placement must not publish a root document"
        );
        assert_eq!(runtime.store.standalone_html(&original.id).unwrap(), before);
        let staged = store.require(&view.id).unwrap().operations["failed-placement"]
            .staged_id
            .clone()
            .unwrap();
        assert!(!runtime.store.dir(&staged).exists());
        assert_eq!(runtime.folders.folder_for(&staged).unwrap(), None);
        drop(session);
        let reopened = Arc::new(LibraryConversationStore::new(
            &runtime.profile_dir,
            &runtime.fingerprint,
        ));
        let next = reopened.open().unwrap();
        let session = reopened
            .begin(state.clone(), &next.id, next.binding_generation)
            .unwrap();
        let applied = call(&session, name, args.clone()).await;
        assert_eq!(
            applied,
            current(
                &runtime,
                operation,
                "applied",
                &staged,
                if name == "clone_library_document" {
                    Some(&original.id)
                } else {
                    None
                },
                true
            )
        );
        assert_eq!(
            runtime.folders.folder_for(&staged).unwrap(),
            Some(folder.id)
        );
        assert_eq!(runtime.store.list().unwrap().len(), 2);
        assert_eq!(runtime.store.standalone_html(&original.id).unwrap(), before);
        assert_eq!(call(&session, name, args).await, applied);
        assert_eq!(runtime.store.list().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn ut_pap_654_complete_refusals_selected_scope_helpers_and_immutable_lifecycle() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: any lifecycle variant omits a refusal field, changes an
    // excluded source, admits a helper write, or edits/opens an immutable original.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let a = runtime.folders.create(None, "Selected folder").unwrap();
    let b = runtime.folders.create(None, "Other folder").unwrap();
    let editable = runtime.store.create("Duplicate", "plain", "").unwrap();
    runtime
        .store
        .update(
            &editable.id,
            None,
            Some("<h1>Editable source</h1>"),
            "",
            None,
        )
        .unwrap();
    let excluded = runtime.store.create("Duplicate", "plain", "").unwrap();
    runtime.folders.assign(&editable.id, Some(&a.id)).unwrap();
    runtime.folders.assign(&excluded.id, Some(&a.id)).unwrap();
    let signer_dir = tempfile::tempdir().unwrap();
    let signer = crate::ledger::identity::NodeIdentity::load_or_generate(
        &signer_dir.path().join("node.key"),
    )
    .unwrap();
    let canonical = "<!doctype html><html><head><title>Duplicate</title></head><body data-papyrus-body><h1>Immutable original</h1></body></html>";
    let entry = crate::ledger::Ledger::new(signer_dir.path().join("fixture-ledger.jsonl"))
        .record(
            &signer,
            "received-fixture",
            canonical.as_bytes(),
            "2026-10-11T10:00:00Z".into(),
        )
        .unwrap();
    let artifact = crate::ledger::proof::embed(canonical, &entry).unwrap();
    let immutable = runtime
        .store
        .import_received(artifact.as_bytes(), "plain", "")
        .unwrap();
    runtime.folders.assign(&immutable.id, Some(&a.id)).unwrap();
    let baseline = [&editable.id, &immutable.id, &excluded.id]
        .into_iter()
        .map(|id| {
            (
                id.clone(),
                runtime.store.read(id).unwrap(),
                runtime.store.standalone_html(id).unwrap(),
                runtime.store.version_token(id).unwrap().encode(),
            )
        })
        .collect::<Vec<_>>();
    let store = runtime.library_conversation.clone();
    let initial = store.open().unwrap();
    let view = store
        .bind(
            &initial.id,
            initial.binding_generation,
            Some(a.id.clone()),
            "untrusted query context".into(),
            vec![editable.id.clone(), immutable.id.clone()],
            &runtime,
        )
        .unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let inspect = call(&session, "inspect_library", json!({})).await;
    assert_eq!(inspect.as_object().unwrap().len(), 4);
    assert_eq!(inspect["binding"], json!(view));
    let mut actual = inspect["documents"].as_array().unwrap().clone();
    actual.sort_by_key(|d| d["meta"]["id"].as_str().unwrap().to_string());
    let mut expected = baseline
        .iter()
        .filter(|(id, _, _, _)| id != &excluded.id)
        .map(|(_, doc, _, revision)| json!({"meta":doc.meta,"revision":revision,"folder_id":a.id}))
        .collect::<Vec<_>>();
    expected.sort_by_key(|d| d["meta"]["id"].as_str().unwrap().to_string());
    assert_eq!(
        actual, expected,
        "duplicate titles retain exactly the explicitly selected stable IDs"
    );
    assert_eq!(
        inspect["folders"],
        json!(runtime.folders.folders().unwrap())
    );
    assert_eq!(
        inspect["folder_summary"],
        runtime
            .library_preparation
            .folder_summary(Some(&a.id))
            .unwrap()
    );
    let revision = runtime.store.version_token(&editable.id).unwrap().encode();
    let helper = session.helper_snapshot();
    assert_eq!(
        helper
            .tools()
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        vec!["inspect_library", "read_library_document"]
    );
    for name in [
        "create_library_document",
        "archive_library_document",
        "delete_library_document",
        "move_library_document",
        "clone_library_document",
        "open_library_document",
    ] {
        let args = match name {
            "create_library_document" => {
                json!({"operation_key":"refusal","identity_ref":runtime.fingerprint,"title":"Created","html":"<h1>Created</h1>","folder_id":a.id})
            }
            "clone_library_document" | "move_library_document" => {
                json!({"operation_key":"refusal","identity_ref":runtime.fingerprint,"document_id":editable.id,"expected_revision":revision,"folder_id":b.id})
            }
            "archive_library_document" => {
                json!({"operation_key":"refusal","identity_ref":runtime.fingerprint,"document_id":editable.id,"expected_revision":revision,"archived":true})
            }
            _ => {
                json!({"operation_key":"refusal","identity_ref":runtime.fingerprint,"document_id":editable.id,"expected_revision":revision})
            }
        };
        let operation = name.trim_end_matches("_library_document");
        let check = |result: &Value, input: &Value| {
            fields(result);
            assert_eq!(result["status"], "refused");
            assert!(result["reason"].as_str().is_some_and(|s| !s.is_empty()));
            let id = input["document_id"].as_str();
            let source = if name == "clone_library_document" {
                id
            } else {
                None
            };
            let target = baseline
                .iter()
                .find(|(target, _, _, _)| Some(target.as_str()) == id && target != &excluded.id);
            assert_eq!(
                *result,
                json!({"operation":operation,"status":"refused","identity_ref":runtime.fingerprint,"document_id":id,"source_id":source,"created_id":null,"revision":target.map(|t|t.3.as_str()),"folder_id":target.map(|_|a.id.as_str()),"archived":target.map(|t|t.1.meta.archived),"destination":null,"reason":result["reason"]})
            );
        };
        let mut variants = Vec::new();
        let mut unknown = args.clone();
        unknown["unknown"] = json!(true);
        variants.push(unknown);
        let mut missing = args.clone();
        missing.as_object_mut().unwrap().remove("operation_key");
        variants.push(missing);
        for (field, value) in [
            ("operation_key", json!(7)),
            ("operation_key", json!("../path")),
            ("identity_ref", json!("foreign")),
            ("identity_ref", json!(false)),
        ] {
            let mut input = args.clone();
            input[field] = value;
            variants.push(input);
        }
        if name == "create_library_document" {
            for (field, value) in [
                ("folder_id", json!("missing")),
                ("folder_id", json!(false)),
                ("title", json!("")),
                ("title", json!(9)),
                ("html", json!(null)),
                ("design", json!("missing")),
            ] {
                let mut input = args.clone();
                input[field] = value;
                variants.push(input);
            }
        } else {
            for (field, value) in [
                ("document_id", json!(excluded.id)),
                ("document_id", json!("../path")),
                ("document_id", json!(false)),
                ("expected_revision", json!("invalid")),
                ("expected_revision", json!(false)),
            ] {
                let mut input = args.clone();
                input[field] = value;
                variants.push(input);
            }
            let mut token = runtime.store.version_token(&editable.id).unwrap();
            token.title = crate::store::VersionToken::digest("changed title");
            let mut stale = args.clone();
            stale["expected_revision"] = json!(token.encode());
            variants.push(stale);
            if name == "archive_library_document" {
                let mut wrong = args.clone();
                wrong["archived"] = json!("true");
                variants.push(wrong);
            }
            if name == "clone_library_document" || name == "move_library_document" {
                let mut wrong = args.clone();
                wrong["folder_id"] = json!("missing");
                variants.push(wrong);
            }
        }
        for input in variants {
            let refused = call(&session, name, input.clone()).await;
            check(&refused, &input);
        }
        let (text, failed) = helper
            .domain()
            .dispatch(&ToolCall {
                id: "forced-helper".into(),
                name: name.into(),
                arguments: args.clone(),
                meta: None,
            })
            .await
            .unwrap();
        assert!(failed);
        let refused = serde_json::from_str(&text).unwrap();
        check(&refused, &args);
        for (id, doc, html, _) in &baseline {
            let now = runtime.store.read(id).unwrap();
            assert_eq!(now.meta, doc.meta);
            assert_eq!(now.body_html, doc.body_html);
            assert_eq!(now.source_html, doc.source_html);
            assert_eq!(runtime.store.standalone_html(id).unwrap(), *html);
            assert!(runtime.store.read_chat(id).unwrap().is_empty());
        }
        assert_eq!(runtime.store.list().unwrap().len(), 3);
    }
    let read = call(
        &session,
        "read_library_document",
        json!({"identity_ref":runtime.fingerprint,"document_id":immutable.id}),
    )
    .await;
    let source = runtime.store.read(&immutable.id).unwrap();
    assert_eq!(
        read,
        json!({"document_id":immutable.id,"identity_ref":runtime.fingerprint,"title":source.meta.title,"html":source.body_html,"design":"plain","revision":runtime.store.version_token(&immutable.id).unwrap().encode(),"archived":false,"immutable":true,"folder_id":a.id})
    );
    let cloned = call(&session,"clone_library_document",json!({"operation_key":"immutable-clone","identity_ref":runtime.fingerprint,"document_id":immutable.id,"expected_revision":read["revision"],"folder_id":a.id})).await;
    let clone_id = cloned["created_id"].as_str().unwrap();
    assert_ne!(clone_id, immutable.id);
    assert_eq!(
        cloned,
        current(
            &runtime,
            "clone",
            "applied",
            clone_id,
            Some(&immutable.id),
            true
        )
    );
    let copy = runtime.store.read(clone_id).unwrap();
    assert!(!copy.meta.immutable);
    assert!(copy.source_html.is_none());
    assert_eq!(copy.body_html, source.body_html);
    assert_eq!(
        copy.meta.pedigree.as_ref().unwrap().root,
        source.meta.pedigree.as_ref().unwrap().root
    );
    assert!(runtime.store.read_chat(clone_id).unwrap().is_empty());
    for archived in [true, false] {
        let result=call(&session,"archive_library_document",json!({"operation_key":if archived{"immutable-archive"}else{"immutable-unarchive"},"identity_ref":runtime.fingerprint,"document_id":immutable.id,"expected_revision":runtime.store.version_token(&immutable.id).unwrap().encode(),"archived":archived})).await;
        assert_eq!(
            result,
            current(&runtime, "archive", "applied", &immutable.id, None, false)
        );
        assert_eq!(
            runtime.store.read(&immutable.id).unwrap().body_html,
            source.body_html
        );
        assert_eq!(
            runtime.store.read(&immutable.id).unwrap().source_html,
            source.source_html
        );
        assert_eq!(
            runtime.store.standalone_html(&immutable.id).unwrap(),
            baseline[1].2
        );
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    session.attach_events(tx);
    let target = immutable.id.clone();
    let args = json!({"operation_key":"immutable-open","identity_ref":runtime.fingerprint,"document_id":target,"expected_revision":runtime.store.version_token(&target).unwrap().encode()});
    let task = {
        let session = session.clone();
        tokio::spawn(async move { call(&session, "open_library_document", args).await })
    };
    let request = rx.recv().await.unwrap();
    assert_eq!(request.as_object().unwrap().len(), 7);
    assert_eq!(request["workspace_id"], view.id);
    assert_eq!(request["document_id"], target);
    assert_eq!(request["identity_ref"], runtime.fingerprint);
    assert_eq!(request["binding_generation"], view.binding_generation);
    assert_eq!(
        request["revision"],
        runtime.store.version_token(&target).unwrap().encode()
    );
    assert_eq!(request["type"], "library_open_request");
    assert!(request["request_id"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    store
        .navigation_decision(
            &view.id,
            request["request_id"].as_str().unwrap(),
            view.binding_generation,
            true,
            "".into(),
        )
        .unwrap();
    let opened = task.await.unwrap();
    let mut expected = current(&runtime, "open", "applied", &target, None, false);
    expected["destination"] = json!({"kind":"document","identity_ref":runtime.fingerprint,"document_id":target,"read_only":true});
    assert_eq!(opened, expected);
    assert_eq!(
        runtime.store.standalone_html(&target).unwrap(),
        baseline[1].2
    );
}

/// Issue #1443: run an Open with an explicit navigation answer and report
/// whether the author was asked at all.
async fn decided_open(
    store: &LibraryConversationStore,
    view: &View,
    session: &Arc<session::LibrarySession>,
    args: Value,
    allow: bool,
) -> (Value, bool) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    session.attach_events(tx);
    let mut action = {
        let session = session.clone();
        tokio::spawn(async move { call(&session, "open_library_document", args).await })
    };
    let request = tokio::select! {
        result = &mut action => return (result.unwrap(), false),
        request = rx.recv() => request.unwrap(),
    };
    store
        .navigation_decision(
            &view.id,
            request["request_id"].as_str().unwrap(),
            view.binding_generation,
            allow,
            if allow {
                String::new()
            } else {
                "Declined".into()
            },
        )
        .unwrap();
    (action.await.unwrap(), true)
}

fn source_paths(runtime: &crate::identities::IdentityRuntime, id: &str) -> Vec<(String, String)> {
    runtime
        .sources
        .list(id)
        .unwrap()
        .sources
        .into_iter()
        .map(|source| (source.kind, source.path))
        .collect()
}

#[tokio::test]
async fn ut_pap_878_handoff_validated_attached_once_and_settled() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-878
    // COUNTEREXAMPLE: a refused or declined hand-over leaves sources attached,
    // the author is asked before an invalid hand-over is refused, a replay
    // attaches twice, or the destination omits the request.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let a = runtime.store.create("Interview A", "plain", "").unwrap();
    let b = runtime.store.create("Interview B", "plain", "").unwrap();
    let archived = runtime.store.create("Old notes", "plain", "").unwrap();
    runtime
        .store
        .set_archived(&archived.id, true, None)
        .unwrap();
    let target = runtime
        .store
        .create("Interview analysis", "plain", "")
        .unwrap();
    let folder = runtime.folders.create(None, "Research").unwrap();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let revision = |id: &str| runtime.store.version_token(id).unwrap().encode();
    let open = |key: &str, handoff: Value| json!({"operation_key":key,"identity_ref":runtime.fingerprint,"document_id":target.id,"expected_revision":revision(&target.id),"handoff":handoff});
    let valid = json!({"request":"  Compare A and B  ","source_document_ids":[a.id,b.id],"source_folder_ids":[folder.id]});
    // Every invalid hand-over refuses before the author is asked.
    for (key, handoff) in [
        (
            "empty",
            json!({"request":"  ","source_document_ids":[],"source_folder_ids":[]}),
        ),
        (
            "unknown-key",
            json!({"request":"x","source_document_ids":[],"source_folder_ids":[],"extra":1}),
        ),
        (
            "missing-key",
            json!({"request":"x","source_document_ids":[]}),
        ),
        (
            "self",
            json!({"request":"x","source_document_ids":[target.id],"source_folder_ids":[]}),
        ),
        (
            "archived",
            json!({"request":"x","source_document_ids":[archived.id],"source_folder_ids":[]}),
        ),
        (
            "unknown-document",
            json!({"request":"x","source_document_ids":["nope-123"],"source_folder_ids":[]}),
        ),
        (
            "unknown-folder",
            json!({"request":"x","source_document_ids":[],"source_folder_ids":["missing-folder"]}),
        ),
        (
            "not-array",
            json!({"request":"x","source_document_ids":"a","source_folder_ids":[]}),
        ),
    ] {
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let (refused, asked) =
            decided_open(&store, &view, &session, open(key, handoff), true).await;
        assert_eq!(refused["status"], "refused", "{key}: {refused}");
        assert!(
            refused["reason"].as_str().is_some_and(|r| !r.is_empty()),
            "{key}"
        );
        assert!(!asked, "{key}: the author was asked before refusal");
        assert!(source_paths(&runtime, &target.id).is_empty(), "{key}");
        drop(session);
    }
    // A declined navigation attaches nothing.
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let (declined, asked) = decided_open(
        &store,
        &view,
        &session,
        open("declined", valid.clone()),
        false,
    )
    .await;
    assert!(asked);
    assert_eq!(declined["status"], "refused");
    assert!(source_paths(&runtime, &target.id).is_empty());
    drop(session);
    // An admitted hand-over attaches exactly the named sources and settles the request.
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let args = open("admitted", valid.clone());
    let (opened, asked) = decided_open(&store, &view, &session, args.clone(), true).await;
    assert!(asked);
    assert_eq!(opened["status"], "applied", "{opened}");
    fields(&opened);
    assert_eq!(
        opened["destination"],
        json!({"kind":"document","identity_ref":runtime.fingerprint,"document_id":target.id,"read_only":false,"handoff":{"request":"Compare A and B"}})
    );
    let attached = source_paths(&runtime, &target.id);
    assert_eq!(
        attached,
        vec![
            (
                "document".to_string(),
                format!("document://library/{}", a.id)
            ),
            (
                "document".to_string(),
                format!("document://library/{}", b.id)
            ),
            (
                "library_folder".to_string(),
                format!("folder://library/{}", folder.id)
            ),
        ]
    );
    // The identical retry in a later turn replays the settled result (asking
    // the author again, as every Open does) and attaches nothing twice.
    drop(session);
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let (replayed, _) = decided_open(&store, &view, &session, args, true).await;
    assert_eq!(replayed, opened);
    assert_eq!(source_paths(&runtime, &target.id), attached);
    // Without a hand-over the destination is unchanged from before #1443.
    drop(session);
    let plain = runtime.store.create("Plain open", "plain", "").unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let (opened, _) = decided_open(&store, &view, &session, json!({"operation_key":"plain","identity_ref":runtime.fingerprint,"document_id":plain.id,"expected_revision":revision(&plain.id)}), true).await;
    assert_eq!(
        opened["destination"],
        json!({"kind":"document","identity_ref":runtime.fingerprint,"document_id":plain.id,"read_only":false})
    );
    assert!(source_paths(&runtime, &plain.id).is_empty());
}

#[tokio::test]
async fn ut_pap_878_rename_validated_written_once_and_settled() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-878
    // COUNTEREXAMPLE: a stale revision renames, an invalid title is stored, a
    // replay writes a second time, or the result revision is not the stored one.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let doc = runtime.store.create("Draft", "plain", "").unwrap();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let revision = || runtime.store.version_token(&doc.id).unwrap().encode();
    let rename = |key: &str, title: &str, rev: String| json!({"operation_key":key,"identity_ref":runtime.fingerprint,"document_id":doc.id,"expected_revision":rev,"title":title});
    for (key, title) in [("empty", "   "), ("two-lines", "One\nTwo")] {
        let refused = call(
            &session,
            "rename_library_document",
            rename(key, title, revision()),
        )
        .await;
        assert_eq!(refused["status"], "refused", "{key}");
        assert_eq!(runtime.store.read_meta(&doc.id).unwrap().title, "Draft");
    }
    let long = "x".repeat(201);
    let refused = call(
        &session,
        "rename_library_document",
        rename("long", &long, revision()),
    )
    .await;
    assert_eq!(refused["status"], "refused");
    let old_revision = revision();
    runtime
        .store
        .update(&doc.id, None, Some("<p>Edited by the author</p>"), "", None)
        .unwrap();
    let stale = call(
        &session,
        "rename_library_document",
        rename("stale", "New", old_revision),
    )
    .await;
    assert_eq!(stale["status"], "refused", "{stale}");
    assert_eq!(runtime.store.read_meta(&doc.id).unwrap().title, "Draft");
    let missing_title = call(&session, "rename_library_document", json!({"operation_key":"no-title","identity_ref":runtime.fingerprint,"document_id":doc.id,"expected_revision":revision()})).await;
    assert_eq!(missing_title["status"], "refused");
    let unchanged = call(
        &session,
        "rename_library_document",
        rename("same", " Draft ", revision()),
    )
    .await;
    assert_eq!(unchanged["status"], "unchanged", "{unchanged}");
    let before = revision();
    let args = rename("rename", "  Interview analysis  ", before.clone());
    let applied = call(&session, "rename_library_document", args.clone()).await;
    fields(&applied);
    assert_eq!(applied["status"], "applied", "{applied}");
    assert_eq!(
        runtime.store.read_meta(&doc.id).unwrap().title,
        "Interview analysis"
    );
    assert_eq!(applied["revision"], json!(revision()));
    assert_ne!(applied["revision"], json!(before));
    assert!(runtime
        .store
        .read(&doc.id)
        .unwrap()
        .body_html
        .contains("Edited by the author"));
    let after = revision();
    let replay = call(&session, "rename_library_document", args).await;
    assert_eq!(replay, applied);
    assert_eq!(revision(), after, "a replay must not write again");
    // Helpers are read-only.
    let helper = session.helper_snapshot();
    let tools: Vec<String> = helper.tools().into_iter().map(|t| t.name).collect();
    assert!(!tools
        .iter()
        .any(|t| t.ends_with("_library_document") && t != "read_library_document"));
    let writable: Vec<String> = session.tools().into_iter().map(|t| t.name).collect();
    for name in [
        "create", "archive", "delete", "move", "clone", "open", "rename",
    ] {
        assert!(
            writable.contains(&format!("{name}_library_document")),
            "{name}"
        );
    }
    let rename_spec = session
        .tools()
        .into_iter()
        .find(|t| t.name == "rename_library_document")
        .unwrap();
    assert_eq!(
        rename_spec.parameters["required"],
        json!([
            "operation_key",
            "identity_ref",
            "document_id",
            "expected_revision",
            "title"
        ])
    );
    let open_spec = session
        .tools()
        .into_iter()
        .find(|t| t.name == "open_library_document")
        .unwrap();
    assert_eq!(
        open_spec.parameters["properties"]["handoff"]["required"],
        json!(["request", "source_document_ids", "source_folder_ids"])
    );
    assert!(session.instructions().contains("handoff.request"));
    assert!(session.instructions().contains("rename_library_document"));
}

#[tokio::test]
async fn ut_pap_878_received_targets_and_rename_after_open_refuse() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-878
    // COUNTEREXAMPLE: a received document takes over work or is renamed, or a
    // rename still runs after the turn opened a document.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let source = runtime.store.create("Interview A", "plain", "").unwrap();
    let signer_dir = tempfile::tempdir().unwrap();
    let signer = crate::ledger::identity::NodeIdentity::load_or_generate(
        &signer_dir.path().join("node.key"),
    )
    .unwrap();
    let canonical = "<!doctype html><html><head><title>Received</title></head><body data-papyrus-body><h1>Received original</h1></body></html>";
    let entry = crate::ledger::Ledger::new(signer_dir.path().join("fixture-ledger.jsonl"))
        .record(
            &signer,
            "received-fixture",
            canonical.as_bytes(),
            "2026-11-05T10:00:00Z".into(),
        )
        .unwrap();
    let artifact = crate::ledger::proof::embed(canonical, &entry).unwrap();
    let received = runtime
        .store
        .import_received(artifact.as_bytes(), "plain", "")
        .unwrap();
    assert!(received.immutable);
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let revision = |id: &str| runtime.store.version_token(id).unwrap().encode();
    let before = runtime.store.read(&received.id).unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let (refused, asked) = decided_open(&store, &view, &session, json!({"operation_key":"received-open","identity_ref":runtime.fingerprint,"document_id":received.id,"expected_revision":revision(&received.id),
        "handoff":{"request":"Analyse it","source_document_ids":[source.id],"source_folder_ids":[]}}), true).await;
    assert_eq!(refused["status"], "refused", "{refused}");
    assert!(!asked);
    assert!(source_paths(&runtime, &received.id).is_empty());
    let renamed = call(&session, "rename_library_document", json!({"operation_key":"received-rename","identity_ref":runtime.fingerprint,"document_id":received.id,"expected_revision":revision(&received.id),"title":"Mine now"})).await;
    assert_eq!(renamed["status"], "refused", "{renamed}");
    assert_eq!(runtime.store.read(&received.id).unwrap().meta, before.meta);
    // After an accepted Open the same turn renames nothing.
    let (opened, _) = decided_open(&store, &view, &session, json!({"operation_key":"plain-open","identity_ref":runtime.fingerprint,"document_id":source.id,"expected_revision":revision(&source.id)}), true).await;
    assert_eq!(opened["status"], "applied");
    let after_open = call(&session, "rename_library_document", json!({"operation_key":"after-open","identity_ref":runtime.fingerprint,"document_id":source.id,"expected_revision":revision(&source.id),"title":"Too late"})).await;
    assert_eq!(after_open["status"], "refused");
    assert_eq!(
        runtime.store.read_meta(&source.id).unwrap().title,
        "Interview A"
    );
}

#[tokio::test]
async fn ut_pap_883_clear_empties_the_record_and_nothing_else() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-883
    // COUNTEREXAMPLE: a stale, foreign or active clear empties the transcript;
    // the draft or model is lost; a replayed operation key answers the deleted
    // chat's settled result; the created document goes with the chat.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let model: crate::model_selection::ModelChoice =
        serde_json::from_value(serde_json::json!({ "model": "fixture/fixture-model" })).unwrap();
    store
        .preferences(&view.id, Some(model.clone()), Some("Next question".into()))
        .unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let created = call(
        &session,
        "create_library_document",
        json!({"operation_key":"again","identity_ref":runtime.fingerprint,"title":"Draft from Library","html":"<h1>Draft from Library</h1>","folder_id":null}),
    )
    .await;
    assert_eq!(created["status"], "applied");
    let first = created["created_id"].as_str().unwrap().to_string();
    store
        .append_chat(
            &view.id,
            &[
                ChatTurn::now("user", "Create a draft"),
                ChatTurn::now("assistant", "Created Draft from Library."),
            ],
        )
        .unwrap();
    store
        .account_calls(
            &view.id,
            &[(
                "chat".into(),
                Some(TokenUsage {
                    input: Some(12),
                    output: Some(7),
                    total: Some(19),
                    ..Default::default()
                }),
            )],
            Some("fixture"),
            Some("fixture-model"),
        )
        .unwrap();
    let staged = store.root.join("prepared").join("left-over");
    std::fs::create_dir_all(&staged).unwrap();
    let fresh = DocumentUsage::from_observations(UsageOrigin::Fresh, BTreeMap::new());
    let before = (
        store.read_chat(&view.id).unwrap(),
        store.read_usage(&view.id).unwrap(),
        std::fs::read(store.root.join("workspace.json")).unwrap(),
        runtime.store.standalone_html(&first).unwrap(),
    );
    assert_eq!(before.0.len(), 2);
    assert_ne!(before.1, fresh);
    assert!(store
        .require(&view.id)
        .unwrap()
        .operations
        .contains_key("again"));
    let generation = view.binding_generation;
    // Foreign and active clears change nothing, nor does a stale one later.
    assert!(matches!(
        store.clear("lib-other", generation),
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        store.clear(&view.id, generation),
        Err(StoreError::InvalidState(m)) if m == "Library request is active"
    ));
    assert!(matches!(
        store.admit_clear(&view.id, generation),
        Err(StoreError::InvalidState(m)) if m == "Library request is active"
    ));
    assert_eq!(
        std::fs::read(store.root.join("workspace.json")).unwrap(),
        before.2
    );
    assert!(staged.is_dir());
    drop(session);
    assert!(matches!(
        store.clear(&view.id, generation + 1),
        Err(StoreError::InvalidState(m)) if m == "Stale library binding"
    ));
    assert_eq!(
        std::fs::read(store.root.join("workspace.json")).unwrap(),
        before.2
    );
    store.admit_clear(&view.id, generation).unwrap();
    let cleared = store.clear(&view.id, generation).unwrap();
    assert_eq!(cleared.binding_generation, generation + 1);
    assert_eq!(cleared.model_selection, Some(model));
    assert_eq!(cleared.composer_draft, "Next question");
    assert_eq!(cleared.identity_ref, runtime.fingerprint);
    assert!(store.read_chat(&view.id).unwrap().is_empty());
    assert_eq!(store.read_usage(&view.id).unwrap(), fresh);
    assert!(store.require(&view.id).unwrap().operations.is_empty());
    assert!(!store.root.join("prepared").exists());
    assert_eq!(runtime.store.standalone_html(&first).unwrap(), before.3);
    // The same operation key now executes afresh instead of replaying.
    let session = store
        .begin(state.clone(), &view.id, cleared.binding_generation)
        .unwrap();
    let second = call(
        &session,
        "create_library_document",
        json!({"operation_key":"again","identity_ref":runtime.fingerprint,"title":"Draft from Library","html":"<h1>Draft from Library</h1>","folder_id":null}),
    )
    .await;
    assert_eq!(second["status"], "applied");
    assert_ne!(second["created_id"], created["created_id"]);
    assert_eq!(
        runtime
            .store
            .list()
            .unwrap()
            .iter()
            .filter(|m| m.title == "Draft from Library")
            .count(),
        2
    );
    drop(session);
    // A store reopened from the same profile sees the same empty state.
    let reopened = LibraryConversationStore::new(&runtime.profile_dir, &runtime.fingerprint);
    assert_eq!(
        reopened.view(&view.id).unwrap().binding_generation,
        generation + 1
    );
    assert_eq!(reopened.read_chat(&view.id).unwrap().len(), 0);
    assert_eq!(reopened.read_usage(&view.id).unwrap(), fresh);
    assert_eq!(
        reopened.view(&view.id).unwrap().composer_draft,
        "Next question"
    );
}

/// Issue #1607: a Library bound to folder F reaching a document X in folder G.
#[tokio::test]
async fn ut_pap_976_open_and_read_reach_the_whole_library() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-976
    // COUNTEREXAMPLE: Open of X refuses as outside the folder, move/archive/
    // rename of X succeed, inspect lists X, X becomes a hand-over source, an
    // archived target is opened with a hand-over, or the result's revision is null.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let f = runtime.folders.create(None, "Knowledge").unwrap();
    let g = runtime.folders.create(None, "Cars").unwrap();
    let a = runtime.store.create("Notes", "plain", "").unwrap();
    runtime.folders.assign(&a.id, Some(&f.id)).unwrap();
    let x = runtime.store.create("Claim Porsche", "plain", "").unwrap();
    runtime.folders.assign(&x.id, Some(&g.id)).unwrap();
    let old = runtime.store.create("Old claim", "plain", "").unwrap();
    runtime.folders.assign(&old.id, Some(&g.id)).unwrap();
    runtime.store.set_archived(&old.id, true, None).unwrap();
    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let view = store
        .bind(
            &view.id,
            view.binding_generation,
            Some(f.id.clone()),
            "".into(),
            vec![],
            &runtime,
        )
        .unwrap();
    let revision = |id: &str| runtime.store.version_token(id).unwrap().encode();
    let begin = || {
        store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap()
    };
    let session = begin();
    // The instructions name the existing-document hand-over and the other library.
    assert!(session
        .instructions()
        .contains("change to an existing document"));
    assert!(session.instructions().contains("switch to that library"));
    // inspect keeps the folder scope.
    let inspect = call(&session, "inspect_library", json!({})).await;
    let listed: Vec<_> = inspect["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["meta"]["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(listed, vec![a.id.clone()]);
    // read reaches X in another folder.
    let read = call(
        &session,
        "read_library_document",
        json!({"identity_ref":runtime.fingerprint,"document_id":x.id}),
    )
    .await;
    assert_eq!(read["title"], "Claim Porsche");
    assert_eq!(
        read["html"],
        json!(runtime.store.read(&x.id).unwrap().body_html)
    );
    assert_eq!(read["revision"], json!(revision(&x.id)));
    assert_eq!(read["folder_id"], json!(g.id));
    // An unknown ID and a foreign identity are not read.
    let unknown = call(
        &session,
        "read_library_document",
        json!({"identity_ref":runtime.fingerprint,"document_id":"nope-123"}),
    )
    .await;
    assert!(
        unknown["error"]
            .as_str()
            .unwrap()
            .contains("Document is not in this library"),
        "{unknown}"
    );
    let foreign = call(
        &session,
        "read_library_document",
        json!({"identity_ref":"foreign","document_id":x.id}),
    )
    .await;
    assert!(foreign["error"].is_string());
    // The other lifecycle operations keep the folder scope.
    let before = runtime.store.standalone_html(&x.id).unwrap();
    for (name, extra) in [
        ("move_library_document", json!({"folder_id":f.id})),
        ("archive_library_document", json!({"archived":true})),
        ("rename_library_document", json!({"title":"Renamed"})),
    ] {
        let mut args = json!({"operation_key":format!("scope-{}", name.trim_end_matches("_library_document")),"identity_ref":runtime.fingerprint,"document_id":x.id,"expected_revision":revision(&x.id)});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        let result = call(&session, name, args).await;
        assert_eq!(result["status"], "refused", "{name}: {result}");
        assert_eq!(
            result["reason"], "Document is outside the captured library scope",
            "{name}"
        );
    }
    assert_eq!(runtime.store.standalone_html(&x.id).unwrap(), before);
    assert_eq!(
        runtime.folders.folder_for(&x.id).unwrap(),
        Some(g.id.clone())
    );
    drop(session);
    let open = |key: &str, id: &str, handoff: Value| json!({"operation_key":key,"identity_ref":runtime.fingerprint,"document_id":id,"expected_revision":revision(id),"handoff":handoff});
    // An archived source, an archived target, an unknown target and a foreign
    // identity refuse before the author is asked.
    for (key, args) in [
        (
            "archived-source",
            open(
                "archived-source",
                &a.id,
                json!({"request":"x","source_document_ids":[old.id],"source_folder_ids":[]}),
            ),
        ),
        (
            "archived-target",
            open(
                "archived-target",
                &old.id,
                json!({"request":"x","source_document_ids":[a.id],"source_folder_ids":[]}),
            ),
        ),
        (
            "unknown-target",
            json!({"operation_key":"unknown-target","identity_ref":runtime.fingerprint,"document_id":"nope-123","expected_revision":revision(&x.id),"handoff":{"request":"x","source_document_ids":[],"source_folder_ids":[]}}),
        ),
        (
            "foreign",
            json!({"operation_key":"foreign","identity_ref":"foreign","document_id":x.id,"expected_revision":revision(&x.id),"handoff":{"request":"x","source_document_ids":[],"source_folder_ids":[]}}),
        ),
    ] {
        let session = begin();
        let (refused, asked) = decided_open(&store, &view, &session, args, true).await;
        assert_eq!(refused["status"], "refused", "{key}: {refused}");
        assert!(!asked, "{key}: the author was asked before refusal");
        drop(session);
    }
    assert!(source_paths(&runtime, &a.id).is_empty());
    assert!(source_paths(&runtime, &old.id).is_empty());
    // A cross-folder non-archived document X in the bound identity IS admitted
    // as a hand-over source for A.
    let session = begin();
    let (cross_source, asked) = decided_open(
        &store,
        &view,
        &session,
        open(
            "x-source-to-a",
            &a.id,
            json!({"request":"Use X","source_document_ids":[x.id],"source_folder_ids":[]}),
        ),
        true,
    )
    .await;
    assert!(asked);
    assert_eq!(cross_source["status"], "applied", "{cross_source}");
    assert_eq!(
        source_paths(&runtime, &a.id),
        vec![(
            "document".to_string(),
            format!("document://library/{}", x.id)
        )]
    );
    drop(session);
    let session = begin();
    let (archived, _) = decided_open(
        &store,
        &view,
        &session,
        open(
            "archived-again",
            &old.id,
            json!({"request":"x","source_document_ids":[],"source_folder_ids":[]}),
        ),
        true,
    )
    .await;
    assert_eq!(
        archived["reason"],
        "An archived document cannot take over work"
    );
    drop(session);
    let session = begin();
    let (unknown, _) = decided_open(&store, &view, &session, json!({"operation_key":"unknown-again","identity_ref":runtime.fingerprint,"document_id":"nope-123","expected_revision":revision(&x.id)}), true).await;
    assert_eq!(unknown["reason"], "Document is not in this library");
    drop(session);
    // An admitted hand-over to X opens X with the request and in-scope sources.
    let session = begin();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    session.attach_events(tx);
    let args = open(
        "note-claim",
        &x.id,
        json!({"request":"  Note that the claim is closed  ","source_document_ids":[a.id],"source_folder_ids":[]}),
    );
    let action = {
        let session = session.clone();
        tokio::spawn(async move { call(&session, "open_library_document", args).await })
    };
    let request = rx.recv().await.unwrap();
    assert_eq!(request["type"], "library_open_request");
    assert_eq!(request["document_id"], json!(x.id));
    store
        .navigation_decision(
            &view.id,
            request["request_id"].as_str().unwrap(),
            view.binding_generation,
            true,
            String::new(),
        )
        .unwrap();
    let opened = action.await.unwrap();
    assert!(rx.try_recv().is_err(), "exactly one navigation request");
    assert_eq!(opened["status"], "applied", "{opened}");
    fields(&opened);
    assert_eq!(opened["revision"], json!(revision(&x.id)));
    assert_eq!(opened["folder_id"], json!(g.id));
    assert_eq!(
        opened["destination"],
        json!({"kind":"document","identity_ref":runtime.fingerprint,"document_id":x.id,"read_only":false,"handoff":{"request":"Note that the claim is closed"}})
    );
    assert_eq!(
        source_paths(&runtime, &x.id),
        vec![(
            "document".to_string(),
            format!("document://library/{}", a.id)
        )]
    );
}

#[tokio::test]
async fn ut_pap_1133_present_library_items_resolves_validates_emits_and_persists() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1133
    // COUNTEREXAMPLE: an unknown or foreign ID emits a library_items event, a
    // read-only helper presents items, a duplicate entry is emitted twice, or
    // raw IDs are permitted in guidance.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let store = runtime.library_conversation.clone();
    let respiratory = runtime.folders.create(None, "Respiratory").unwrap();
    let copd_a = runtime
        .folders
        .create(Some(&respiratory.id), "Exacerbated COPD")
        .unwrap();
    let prevention = runtime.folders.create(None, "Prevention").unwrap();
    let copd_b = runtime
        .folders
        .create(Some(&prevention.id), "Exacerbated COPD")
        .unwrap();

    let doc_a = runtime.store.create("63/m with COPD", "plain", "").unwrap();
    runtime.folders.assign(&doc_a.id, Some(&copd_a.id)).unwrap();
    let doc_b = runtime
        .store
        .create("72/m with COPD and lactic acidosis", "plain", "")
        .unwrap();
    runtime.folders.assign(&doc_b.id, Some(&copd_b.id)).unwrap();
    let archived_doc = runtime
        .store
        .create("Archived COPD note", "plain", "")
        .unwrap();
    runtime
        .store
        .set_archived(&archived_doc.id, true, None)
        .unwrap();

    let mut view = store.open().unwrap();
    view = store
        .bind(
            &view.id,
            view.binding_generation,
            Some(respiratory.id.clone()),
            String::new(),
            vec![],
            &runtime,
        )
        .unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();

    // present_library_items is read-only and exposed only to writable sessions.
    assert!(!session.domain().is_write("present_library_items"));
    assert!(session.domain().handles("present_library_items"));
    assert!(session
        .tools()
        .iter()
        .any(|tool| tool.name == "present_library_items"));
    let helper = session.helper_snapshot();
    assert!(!helper
        .tools()
        .iter()
        .any(|tool| tool.name == "present_library_items"));
    let (helper_text, helper_failed) = helper
        .domain()
        .dispatch(&ToolCall {
            id: "call".into(),
            name: "present_library_items".into(),
            arguments: json!({"items":[{"kind":"document","id":doc_a.id}]}),
            meta: None,
        })
        .await
        .unwrap();
    assert!(helper_failed);
    let helper_refused: Value = serde_json::from_str(&helper_text).unwrap();
    assert_eq!(
        helper_refused["error"],
        "invalid document state: Helpers cannot present library items"
    );

    // Valid call across folders + duplicate collapsing + authoritative metadata resolution.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    session.attach_events(tx);
    let presented = call(
        &session,
        "present_library_items",
        json!({
            "heading": "  COPD   matches\nin library  ",
            "show_in_library": true,
            "items": [
                {"kind": "document", "id": doc_a.id, "note": "  Primary \n case  "},
                {"kind": "document", "id": doc_b.id},
                {"kind": "document", "id": doc_a.id, "note": "duplicate ignored"},
                {"kind": "folder", "id": copd_a.id},
                {"kind": "folder", "id": copd_b.id},
                {"kind": "folder", "id": prevention.id},
                {"kind": "document", "id": archived_doc.id}
            ]
        }),
    )
    .await;
    assert_eq!(presented["status"], "presented", "{presented}");
    assert_eq!(presented["count"], 6);
    assert_eq!(presented["heading"], "COPD matches in library");
    assert_eq!(presented["show_in_library"], true);
    assert_eq!(
        presented["items"][0],
        json!({
            "kind": "document",
            "id": doc_a.id,
            "title": "63/m with COPD",
            "path": "Respiratory / Exacerbated COPD",
            "note": "Primary case",
            "archived": false,
            "immutable": false
        })
    );
    assert_eq!(
        presented["items"][1],
        json!({
            "kind": "document",
            "id": doc_b.id,
            "title": "72/m with COPD and lactic acidosis",
            "path": "Prevention / Exacerbated COPD",
            "archived": false,
            "immutable": false
        })
    );
    assert_eq!(
        presented["items"][2],
        json!({
            "kind": "folder",
            "id": copd_a.id,
            "title": "Exacerbated COPD",
            "path": "Respiratory",
            "archived": false,
            "immutable": false
        })
    );
    assert_eq!(
        presented["items"][3],
        json!({
            "kind": "folder",
            "id": copd_b.id,
            "title": "Exacerbated COPD",
            "path": "Prevention",
            "archived": false,
            "immutable": false
        })
    );
    assert_eq!(
        presented["items"][4],
        json!({
            "kind": "folder",
            "id": prevention.id,
            "title": "Prevention",
            "archived": false,
            "immutable": false
        })
    );
    assert_eq!(presented["items"][5]["archived"], true);

    let event = rx.recv().await.unwrap();
    assert_eq!(event["type"], "library_items");
    assert_eq!(event["workspace_id"], view.id);
    assert_eq!(event["binding_generation"], view.binding_generation);
    assert_eq!(event["presentation"]["items"].as_array().unwrap().len(), 6);
    assert_eq!(session.presented_library_items().unwrap().items.len(), 6);

    // Invalid inputs refuse cleanly without emitting events or overwriting state.
    let invalid_cases = vec![
        json!({"items": []}),
        json!({"items": [{"kind": "document", "id": "nope-missing"}]}),
        json!({"items": [{"kind": "folder", "id": "fld-missing"}]}),
        json!({"items": [{"kind": "document", "id": doc_a.id}], "extra": 1}),
        json!({"items": [{"kind": "document", "id": doc_a.id, "title": "Spoofed"}]}),
        json!({"items": [{"kind": "document", "id": doc_a.id}], "heading": "   "}),
        json!({"items": [{"kind": "document", "id": doc_a.id}], "heading": "h".repeat(161)}),
        json!({"items": [{"kind": "document", "id": doc_a.id, "note": "n".repeat(241)}]}),
        json!({"items": (0..51).map(|_| json!({"kind": "document", "id": doc_a.id})).collect::<Vec<_>>()}),
    ];
    for args in invalid_cases {
        let refused = call(&session, "present_library_items", args.clone()).await;
        assert!(
            refused.get("error").is_some(),
            "expected refusal for {args}: {refused}"
        );
        assert!(rx.try_recv().is_err(), "refusal must emit no event");
    }
    // Prior valid presentation remains intact after refusals.
    assert_eq!(session.presented_library_items().unwrap().items.len(), 6);

    // Second valid call replaces the stored presentation.
    let updated = call(
        &session,
        "present_library_items",
        json!({"show_in_library": false, "items": [{"kind": "folder", "id": copd_a.id}]}),
    )
    .await;
    assert_eq!(updated["count"], 1);
    assert_eq!(updated["show_in_library"], false);
    assert_eq!(session.presented_library_items().unwrap().items.len(), 1);
    let _ = rx.recv().await.unwrap();

    // Refused after an admitted Open in the same turn.
    let rev_a = runtime.store.version_token(&doc_a.id).unwrap().encode();
    let (opened, asked) = decided_open(
        &store,
        &view,
        &session,
        json!({"operation_key":"open-before-present","identity_ref":runtime.fingerprint,"document_id":doc_a.id,"expected_revision":rev_a}),
        true,
    )
    .await;
    assert!(asked && opened["status"] == "applied");
    let after_open = call(
        &session,
        "present_library_items",
        json!({"items": [{"kind": "document", "id": doc_b.id}]}),
    )
    .await;
    assert_eq!(
        after_open["error"],
        "invalid document state: The library turn already opened a document"
    );

    // Prompt & tool copy hygiene.
    let instructions = session.instructions();
    assert!(instructions.contains("present_library_items"));
    assert!(instructions.contains("never print raw internal document IDs"));
    let search_specs = crate::authoring::model_tools::library::LibraryTurn::new(
        state.identities.clone(),
        runtime.clone(),
    )
    .specs();
    for spec in search_specs {
        assert!(
            spec.description
                .contains("never raw internal IDs or identity hashes"),
            "{}: {}",
            spec.name,
            spec.description
        );
    }
}

#[tokio::test]
async fn ut_pap_1149_handoff_sources_reach_all_folders_of_bound_identity() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1149
    // COUNTEREXAMPLE: a cross-folder source document X in the active identity is
    // refused as "Document is outside the captured library scope", attaches with
    // in_context: false, or a self/archived/malformed/foreign-identity source
    // asks for navigation or attaches to the target.
    let (_dir, state) = environment().await;
    let first_fp = state.identities.current().fingerprint.clone();
    let foreign_fp = state
        .identities
        .create("Foreign")
        .await
        .unwrap()
        .fingerprint;
    state.identities.select(&foreign_fp).await.unwrap();
    let foreign_doc = state
        .identities
        .current()
        .store
        .create("Foreign COPD", "plain", "")
        .unwrap();
    state.identities.select(&first_fp).await.unwrap();

    let runtime = state.identities.current();
    let folder_f = runtime.folders.create(None, "Inbox").unwrap();
    let folder_g = runtime.folders.create(None, "Pulmonology").unwrap();

    let target = runtime.store.create("COPD Summary", "plain", "").unwrap();
    runtime
        .folders
        .assign(&target.id, Some(&folder_f.id))
        .unwrap();
    let source_x = runtime
        .store
        .create("COPD Case X", "plain", "<p>Body X</p>")
        .unwrap();
    runtime
        .folders
        .assign(&source_x.id, Some(&folder_g.id))
        .unwrap();
    let archived_y = runtime
        .store
        .create("Archived COPD Y", "plain", "")
        .unwrap();
    runtime
        .folders
        .assign(&archived_y.id, Some(&folder_g.id))
        .unwrap();
    runtime
        .store
        .set_archived(&archived_y.id, true, None)
        .unwrap();

    let store = runtime.library_conversation.clone();
    let mut view = store.open().unwrap();
    view = store
        .bind(
            &view.id,
            view.binding_generation,
            Some(folder_f.id.clone()),
            String::new(),
            vec![],
            &runtime,
        )
        .unwrap();

    let revision = |id: &str| runtime.store.version_token(id).unwrap().encode();
    let open_args = |key: &str, docs: Value, folders: Value| {
        json!({
            "operation_key": key,
            "identity_ref": runtime.fingerprint,
            "document_id": target.id,
            "expected_revision": revision(&target.id),
            "handoff": {
                "request": "Summarize COPD case",
                "source_document_ids": docs,
                "source_folder_ids": folders,
            }
        })
    };

    // Self, archived cross-folder, malformed/unknown, and foreign-identity sources
    // all refuse BEFORE asking the author to navigate, attaching nothing.
    for (key, docs) in [
        ("self", json!([target.id])),
        ("archived-cross-folder", json!([archived_y.id])),
        ("unknown", json!(["nope-123"])),
        ("malformed", json!(["../bad"])),
        ("foreign-identity", json!([foreign_doc.id])),
    ] {
        let session = store
            .begin(state.clone(), &view.id, view.binding_generation)
            .unwrap();
        let (refused, asked) = decided_open(
            &store,
            &view,
            &session,
            open_args(key, docs, json!([])),
            true,
        )
        .await;
        assert_eq!(refused["status"], "refused", "{key}: {refused}");
        assert!(!asked, "{key}: author was asked before refusal");
        assert!(source_paths(&runtime, &target.id).is_empty(), "{key}");
        drop(session);
    }

    // Cross-folder non-archived document X + folder G in the active identity are
    // admitted and attached as active context sources (`in_context: true`).
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let (opened, asked) = decided_open(
        &store,
        &view,
        &session,
        open_args(
            "cross-folder-source",
            json!([source_x.id]),
            json!([folder_g.id]),
        ),
        true,
    )
    .await;
    assert!(asked);
    assert_eq!(opened["status"], "applied", "{opened}");
    assert_eq!(
        opened["destination"]["handoff"]["request"],
        json!("Summarize COPD case")
    );
    let list = runtime.sources.list(&target.id).unwrap();
    let doc_source = list
        .sources
        .iter()
        .find(|s| s.path == format!("document://library/{}", source_x.id))
        .expect("cross-folder document source attached");
    assert!(doc_source.in_context);
    let folder_source = list
        .sources
        .iter()
        .find(|s| s.path == format!("folder://library/{}", folder_g.id))
        .expect("cross-folder folder source attached");
    assert!(folder_source.in_context);

    let instructions = session.instructions();
    assert!(instructions.contains("handoff.source_document_ids/source_folder_ids"));
    assert!(instructions.contains("in any folder of this library"));
    assert!(instructions.contains("cannot be opened or attached"));
    assert!(instructions.contains("papyrus:doc/<document_id>"));
    assert!(instructions.contains("papyrus:folder/<folder_id>"));
    let open_spec = session
        .tools()
        .into_iter()
        .find(|t| t.name == "open_library_document")
        .expect("open_library_document tool");
    let handoff_desc = open_spec.parameters["properties"]["handoff"]["description"]
        .as_str()
        .unwrap_or("");
    assert!(handoff_desc.contains("non-archived library documents (in any folder of this library)"));
}

#[tokio::test]
async fn ut_pap_1151_cross_folder_selected_working_set_binds_inspects_and_mutates() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1151
    // COUNTEREXAMPLE: bind refuses a valid document from another folder of the
    // same identity, inspect_library returns unselected documents in the bound
    // folder when selected_ids is non-empty, an unselected document in the
    // bound folder mutates, or a cross-folder selected document cannot be moved.
    let (_dir, state) = environment().await;
    let first_fp = state.identities.current().fingerprint.clone();
    let foreign_fp = state
        .identities
        .create("Foreign")
        .await
        .unwrap()
        .fingerprint;
    state.identities.select(&foreign_fp).await.unwrap();
    let foreign_doc = state
        .identities
        .current()
        .store
        .create("Foreign Note", "plain", "")
        .unwrap();
    state.identities.select(&first_fp).await.unwrap();

    let runtime = state.identities.current();
    let folder_f = runtime.folders.create(None, "Inbox").unwrap();
    let folder_g1 = runtime.folders.create(None, "Respiratory").unwrap();
    let folder_g2 = runtime.folders.create(None, "Prevention").unwrap();
    let folder_dest = runtime.folders.create(None, "Archive Box").unwrap();

    let unselected_in_f = runtime
        .store
        .create("Unselected Inbox Note", "plain", "")
        .unwrap();
    runtime
        .folders
        .assign(&unselected_in_f.id, Some(&folder_f.id))
        .unwrap();
    let doc_g1 = runtime
        .store
        .create("COPD Case 1", "plain", "<p>Case 1</p>")
        .unwrap();
    runtime
        .folders
        .assign(&doc_g1.id, Some(&folder_g1.id))
        .unwrap();
    let doc_g2 = runtime
        .store
        .create("COPD Case 2", "plain", "<p>Case 2</p>")
        .unwrap();
    runtime
        .folders
        .assign(&doc_g2.id, Some(&folder_g2.id))
        .unwrap();

    let store = runtime.library_conversation.clone();
    let initial = store.open().unwrap();

    // Unknown, malformed, and foreign-identity selected_ids still refuse cleanly.
    for bad in ["nope-123", "../bad", foreign_doc.id.as_str()] {
        assert!(
            store
                .bind(
                    &initial.id,
                    initial.binding_generation,
                    Some(folder_f.id.clone()),
                    String::new(),
                    vec![bad.to_string()],
                    &runtime,
                )
                .is_err(),
            "expected bind refusal for {bad}"
        );
    }

    // Binding cross-folder documents deduplicates & sorts selected_ids.
    let view = store
        .bind(
            &initial.id,
            initial.binding_generation,
            Some(folder_f.id.clone()),
            String::new(),
            vec![doc_g2.id.clone(), doc_g1.id.clone(), doc_g1.id.clone()],
            &runtime,
        )
        .unwrap();
    let mut expected_selected = vec![doc_g1.id.clone(), doc_g2.id.clone()];
    expected_selected.sort();
    assert_eq!(view.selected_ids, expected_selected);
    assert_eq!(view.folder_id.as_deref(), Some(folder_f.id.as_str()));

    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    assert!(session
        .instructions()
        .contains("library_binding.selected_ids"));

    // inspect_library returns ONLY the cross-folder selected working set with actual folder_ids.
    let inspect = call(&session, "inspect_library", json!({})).await;
    let inspected_docs = inspect["documents"].as_array().unwrap();
    assert_eq!(inspected_docs.len(), 2, "{inspect}");
    let by_id: std::collections::BTreeMap<String, String> = inspected_docs
        .iter()
        .map(|d| {
            (
                d["meta"]["id"].as_str().unwrap().to_string(),
                d["folder_id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(by_id.get(&doc_g1.id), Some(&folder_g1.id));
    assert_eq!(by_id.get(&doc_g2.id), Some(&folder_g2.id));
    assert!(!by_id.contains_key(&unselected_in_f.id));

    let revision = |id: &str| runtime.store.version_token(id).unwrap().encode();

    // Unselected document inside the focused folder F refuses lifecycle mutations.
    for (op, extra) in [
        (
            "move_library_document",
            json!({"folder_id": folder_dest.id}),
        ),
        ("archive_library_document", json!({"archived": true})),
        ("rename_library_document", json!({"title": "Changed"})),
    ] {
        let mut args = json!({
            "operation_key": format!("unsel-{}", op.trim_end_matches("_library_document")),
            "identity_ref": runtime.fingerprint,
            "document_id": unselected_in_f.id,
            "expected_revision": revision(&unselected_in_f.id),
        });
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        let refused = call(&session, op, args).await;
        assert_eq!(refused["status"], "refused", "{op}: {refused}");
        assert_eq!(
            refused["reason"], "Document is outside the captured library scope",
            "{op}"
        );
    }

    // Both cross-folder selected documents move into Dest, and doc_g1 can then be renamed in the same turn.
    for (idx, doc_id) in [&doc_g1.id, &doc_g2.id].into_iter().enumerate() {
        let moved = call(
            &session,
            "move_library_document",
            json!({
                "operation_key": format!("move-{idx}"),
                "identity_ref": runtime.fingerprint,
                "document_id": doc_id,
                "expected_revision": revision(doc_id),
                "folder_id": folder_dest.id,
            }),
        )
        .await;
        assert_eq!(moved["status"], "applied", "{moved}");
        assert_eq!(moved["folder_id"], json!(folder_dest.id));
        assert_eq!(
            runtime.folders.folder_for(doc_id).unwrap().as_deref(),
            Some(folder_dest.id.as_str())
        );
    }
    let renamed = call(
        &session,
        "rename_library_document",
        json!({
            "operation_key": "rename-moved-g1",
            "identity_ref": runtime.fingerprint,
            "document_id": doc_g1.id,
            "expected_revision": revision(&doc_g1.id),
            "title": "COPD Case 1 Renamed",
        }),
    )
    .await;
    assert_eq!(renamed["status"], "applied", "{renamed}");
    assert_eq!(
        runtime.store.read_meta(&doc_g1.id).unwrap().title,
        "COPD Case 1 Renamed"
    );

    // Helper snapshot sees the selected working set for reads, refuses unselected_in_f, and has zero write tools.
    let helper = session.helper_snapshot();
    assert!(!helper
        .tools()
        .iter()
        .any(|t| session.domain().is_write(&t.name)));
    let (read_selected, failed_selected) = helper
        .domain()
        .dispatch(&ToolCall {
            id: "h-read".into(),
            name: "read_library_document".into(),
            arguments: json!({"identity_ref": runtime.fingerprint, "document_id": doc_g1.id}),
            meta: None,
        })
        .await
        .unwrap();
    assert!(!failed_selected, "{read_selected}");
    let (read_unsel, failed_unsel) = helper
        .domain()
        .dispatch(&ToolCall {
            id: "h-unsel".into(),
            name: "read_library_document".into(),
            arguments: json!({"identity_ref": runtime.fingerprint, "document_id": unselected_in_f.id}),
            meta: None,
        })
        .await
        .unwrap();
    assert!(failed_unsel, "{read_unsel}");
}

#[tokio::test]
async fn ut_pap_654_create_library_document_uses_identity_default_style() {
    // CONFORMANCE: REQ-PAP-313 / UT-PAP-598
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-654
    // COUNTEREXAMPLE: create_library_document omitting design ignores the
    // identity's configured default style and hardcodes shipped plain.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let default_view = runtime
        .style_workspaces
        .set_default_style_by_key(&state.designs, "pop-art")
        .unwrap();
    assert!(default_view.default_style.starts_with("style-"));
    let published = runtime
        .style_workspaces
        .published_catalogue(&state.designs)
        .unwrap();
    let expected_css = published
        .css(&default_view.default_style)
        .unwrap()
        .to_owned();

    let view = runtime.library_conversation.open().unwrap();
    let session = runtime
        .library_conversation
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();

    let created = call(
        &session,
        "create_library_document",
        json!({
            "operation_key": "create-default-style",
            "identity_ref": runtime.fingerprint,
            "title": "Uses Identity Default",
            "html": "<h1>Styled</h1>",
            "folder_id": null
        }),
    )
    .await;
    assert_eq!(created["status"], "applied", "{created}");
    let doc_id = created["created_id"].as_str().unwrap();
    let meta = runtime.store.read_meta(doc_id).unwrap();
    assert_eq!(meta.design, default_view.default_style);
    let standalone = runtime.store.standalone_html(doc_id).unwrap();
    assert!(standalone.contains(&expected_css));

    let explicit = call(
        &session,
        "create_library_document",
        json!({
            "operation_key": "create-explicit-style",
            "identity_ref": runtime.fingerprint,
            "title": "Uses Explicit Style",
            "html": "<h1>Plain</h1>",
            "design": "plain",
            "folder_id": null
        }),
    )
    .await;
    assert_eq!(explicit["status"], "applied", "{explicit}");
    let explicit_id = explicit["created_id"].as_str().unwrap();
    assert_eq!(
        runtime.store.read_meta(explicit_id).unwrap().design,
        "plain"
    );
}

fn folder_result_fields(result: &Value) {
    let mut keys = result
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort();
    let mut required = vec![
        "operation",
        "status",
        "identity_ref",
        "folder_id",
        "created_id",
        "name",
        "parent_id",
        "path",
        "archived",
        "affected_document_ids",
        "unchanged_document_count",
        "reason",
    ];
    required.sort();
    assert_eq!(keys, required, "{result}");
}

#[tokio::test]
async fn ut_pap_1276_folder_lifecycle_tools_and_recovery() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1276
    // COUNTEREXAMPLE: a folder tool is exposed to a helper or succeeds after Open,
    // create/move violates depth 5 or duplicates on unsettled replay, archive
    // alters folder records or skips nested/immutable documents, or a wrong result
    // field is returned.
    let (_dir, state) = environment().await;
    let first_fp = state.identities.current().fingerprint.clone();
    let foreign_fp = state
        .identities
        .create("Foreign")
        .await
        .unwrap()
        .fingerprint;
    state.identities.select(&foreign_fp).await.unwrap();
    let foreign_folder = state
        .identities
        .current()
        .folders
        .create(None, "Foreign Folder")
        .unwrap();
    state.identities.select(&first_fp).await.unwrap();

    let runtime = state.identities.current();
    let focus = runtime.folders.create(None, "Focused").unwrap();
    let other_root = runtime.folders.create(None, "Other Root").unwrap();
    let doc_root = runtime
        .store
        .create("Alpha", "plain", "<p>Alpha</p>")
        .unwrap();
    let doc_focus = runtime
        .store
        .create("Focus Doc", "plain", "<p>Focus</p>")
        .unwrap();
    runtime
        .folders
        .assign(&doc_focus.id, Some(&focus.id))
        .unwrap();
    let store = runtime.library_conversation.clone();
    let opened = store.open().unwrap();
    let view = store
        .bind(
            &opened.id,
            opened.binding_generation,
            Some(focus.id.clone()),
            String::new(),
            vec![doc_focus.id.clone()],
            &runtime,
        )
        .unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();

    // Verify tool visibility and instructions.
    let writable_tools: Vec<String> = session.tools().into_iter().map(|t| t.name).collect();
    for name in [
        "create_library_folder",
        "rename_library_folder",
        "move_library_folder",
        "archive_library_folder",
    ] {
        assert!(writable_tools.contains(&name.to_string()), "{name}");
        assert!(session.instructions().contains(name), "{name}");
    }
    assert!(!writable_tools.contains(&"delete_library_folder".to_string()));
    let helper = session.helper_snapshot();
    let helper_tools: Vec<String> = helper.tools().into_iter().map(|t| t.name).collect();
    for name in [
        "create_library_folder",
        "rename_library_folder",
        "move_library_folder",
        "archive_library_folder",
    ] {
        assert!(!helper_tools.contains(&name.to_string()), "{name}");
    }
    let (helper_text, helper_failed) = helper
        .domain()
        .dispatch(&ToolCall {
            id: "h".into(),
            name: "create_library_folder".into(),
            arguments: json!({
                "operation_key": "helper-folder",
                "identity_ref": runtime.fingerprint,
                "name": "Nope",
                "parent_id": null
            }),
            meta: None,
        })
        .await
        .unwrap();
    assert!(helper_failed);
    let helper_val: Value = serde_json::from_str(&helper_text).unwrap();
    folder_result_fields(&helper_val);
    assert_eq!(helper_val["operation"], "create_folder");
    assert_eq!(helper_val["status"], "refused");
    assert!(helper_val["created_id"].is_null());

    // CREATE: root + nested, trimmed name, replay, bad args, depth limit, sibling collision.
    let create_args = json!({
        "operation_key": "folder-create-1",
        "identity_ref": runtime.fingerprint,
        "name": "  Projects  ",
        "parent_id": null
    });
    let created = call(&session, "create_library_folder", create_args.clone()).await;
    folder_result_fields(&created);
    assert_eq!(created["operation"], "create_folder");
    assert_eq!(created["status"], "applied");
    assert_eq!(created["name"], "Projects");
    assert_eq!(created["parent_id"], Value::Null);
    assert_eq!(created["path"], "Projects");
    let projects_id = created["created_id"].as_str().unwrap().to_string();
    assert_eq!(created["folder_id"], projects_id);
    assert!(created["reason"].is_null());
    assert_eq!(
        call(&session, "create_library_folder", create_args.clone()).await,
        created
    );
    let reused_diff = call(
        &session,
        "create_library_folder",
        json!({
            "operation_key": "folder-create-1",
            "identity_ref": runtime.fingerprint,
            "name": "Different",
            "parent_id": null
        }),
    )
    .await;
    assert_eq!(reused_diff["status"], "refused");

    for (key, bad_args) in [
        (
            "bad-dup",
            json!({"operation_key": "bad-dup", "identity_ref": runtime.fingerprint, "name": "projects", "parent_id": null}),
        ),
        (
            "bad-empty",
            json!({"operation_key": "bad-empty", "identity_ref": runtime.fingerprint, "name": "   ", "parent_id": null}),
        ),
        (
            "bad-long",
            json!({"operation_key": "bad-long", "identity_ref": runtime.fingerprint, "name": "x".repeat(256), "parent_id": null}),
        ),
        (
            "bad-parent",
            json!({"operation_key": "bad-parent", "identity_ref": runtime.fingerprint, "name": "Sub", "parent_id": foreign_folder.id}),
        ),
        (
            "bad-identity",
            json!({"operation_key": "bad-identity", "identity_ref": foreign_fp, "name": "Sub", "parent_id": null}),
        ),
        (
            "bad-extra",
            json!({"operation_key": "bad-extra", "identity_ref": runtime.fingerprint, "name": "Sub", "parent_id": null, "extra": 1}),
        ),
    ] {
        let refused = call(&session, "create_library_folder", bad_args).await;
        folder_result_fields(&refused);
        assert_eq!(refused["status"], "refused", "{key}: {refused}");
        assert!(refused["created_id"].is_null(), "{key}: {refused}");
        assert!(
            refused["reason"].as_str().is_some_and(|r| !r.is_empty()),
            "{key}: {refused}"
        );
    }

    // Build depth 2..5 and verify depth 6 refuses.
    let mut parent = projects_id.clone();
    let mut chain_ids = vec![projects_id.clone()];
    for level in 2..=5 {
        let res = call(
            &session,
            "create_library_folder",
            json!({
                "operation_key": format!("depth-{level}"),
                "identity_ref": runtime.fingerprint,
                "name": format!("L{level}"),
                "parent_id": parent
            }),
        )
        .await;
        assert_eq!(res["status"], "applied", "level {level}: {res}");
        parent = res["created_id"].as_str().unwrap().to_string();
        chain_ids.push(parent.clone());
    }
    let too_deep = call(
        &session,
        "create_library_folder",
        json!({
            "operation_key": "depth-6",
            "identity_ref": runtime.fingerprint,
            "name": "L6",
            "parent_id": parent
        }),
    )
    .await;
    assert_eq!(too_deep["status"], "refused");
    assert!(too_deep["reason"].as_str().unwrap().contains("five levels"));

    // RENAME: unchanged, case-only rename, full rename across active identity (outside focus).
    let same_name = call(
        &session,
        "rename_library_folder",
        json!({
            "operation_key": "rename-same",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "name": "Other Root"
        }),
    )
    .await;
    folder_result_fields(&same_name);
    assert_eq!(same_name["operation"], "rename_folder");
    assert_eq!(same_name["status"], "unchanged");

    let case_rename = call(
        &session,
        "rename_library_folder",
        json!({
            "operation_key": "rename-case",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "name": "other root"
        }),
    )
    .await;
    assert_eq!(case_rename["status"], "applied");
    assert_eq!(case_rename["name"], "other root");

    let renamed = call(
        &session,
        "rename_library_folder",
        json!({
            "operation_key": "rename-dup-check",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "name": "PROJECTS"
        }),
    )
    .await;
    assert_eq!(renamed["status"], "refused");

    let renamed_ok = call(
        &session,
        "rename_library_folder",
        json!({
            "operation_key": "rename-ok",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "name": "Archive Target"
        }),
    )
    .await;
    assert_eq!(renamed_ok["status"], "applied");
    assert_eq!(renamed_ok["name"], "Archive Target");
    assert_eq!(renamed_ok["path"], "Archive Target");

    // MOVE: same-parent unchanged, cycle refusal, subtree-height depth refusal, valid move, move to root.
    let child_of_target = runtime
        .folders
        .create(Some(&other_root.id), "Sub Target")
        .unwrap();
    let unchanged_move = call(
        &session,
        "move_library_folder",
        json!({
            "operation_key": "move-same",
            "identity_ref": runtime.fingerprint,
            "folder_id": child_of_target.id,
            "parent_id": other_root.id
        }),
    )
    .await;
    folder_result_fields(&unchanged_move);
    assert_eq!(unchanged_move["operation"], "move_folder");
    assert_eq!(unchanged_move["status"], "unchanged");

    let cycle_move = call(
        &session,
        "move_library_folder",
        json!({
            "operation_key": "move-cycle",
            "identity_ref": runtime.fingerprint,
            "folder_id": projects_id,
            "parent_id": chain_ids[2]
        }),
    )
    .await;
    assert_eq!(cycle_move["status"], "refused");

    let deep_move = call(
        &session,
        "move_library_folder",
        json!({
            "operation_key": "move-deep",
            "identity_ref": runtime.fingerprint,
            "folder_id": projects_id,
            "parent_id": other_root.id
        }),
    )
    .await;
    assert_eq!(deep_move["status"], "refused");
    assert!(deep_move["reason"]
        .as_str()
        .unwrap()
        .contains("five levels"));

    let moved = call(
        &session,
        "move_library_folder",
        json!({
            "operation_key": "move-ok",
            "identity_ref": runtime.fingerprint,
            "folder_id": child_of_target.id,
            "parent_id": null
        }),
    )
    .await;
    assert_eq!(moved["status"], "applied");
    assert_eq!(moved["parent_id"], Value::Null);
    assert_eq!(moved["path"], "Sub Target");

    let moved_back = call(
        &session,
        "move_library_folder",
        json!({
            "operation_key": "move-back",
            "identity_ref": runtime.fingerprint,
            "folder_id": child_of_target.id,
            "parent_id": other_root.id
        }),
    )
    .await;
    assert_eq!(moved_back["status"], "applied");
    assert_eq!(moved_back["path"], "Archive Target / Sub Target");

    // ARCHIVE: archives direct + nested docs (including immutable), preserves folder structure.
    let doc_top = runtime
        .store
        .create("Top Doc", "plain", "<p>Top</p>")
        .unwrap();
    let doc_nested = runtime
        .store
        .create("Nested Doc", "plain", "<p>Nested</p>")
        .unwrap();
    let signer_dir = tempfile::tempdir().unwrap();
    let signer = crate::ledger::identity::NodeIdentity::load_or_generate(
        &signer_dir.path().join("node.key"),
    )
    .unwrap();
    let canonical = "<!doctype html><html><head><title>Received Doc</title></head><body data-papyrus-body><p>Received</p></body></html>";
    let entry = crate::ledger::Ledger::new(signer_dir.path().join("fixture-ledger.jsonl"))
        .record(
            &signer,
            "received-folder-archive",
            canonical.as_bytes(),
            "2026-12-21T10:00:00Z".into(),
        )
        .unwrap();
    let artifact = crate::ledger::proof::embed(canonical, &entry).unwrap();
    let doc_imm = runtime
        .store
        .import_received(artifact.as_bytes(), "plain", "")
        .unwrap();
    runtime
        .folders
        .assign(&doc_top.id, Some(&other_root.id))
        .unwrap();
    runtime
        .folders
        .assign(&doc_nested.id, Some(&child_of_target.id))
        .unwrap();
    runtime
        .folders
        .assign(&doc_imm.id, Some(&child_of_target.id))
        .unwrap();

    let empty_arch = call(
        &session,
        "archive_library_folder",
        json!({
            "operation_key": "arch-empty",
            "identity_ref": runtime.fingerprint,
            "folder_id": chain_ids[4],
            "archived": true
        }),
    )
    .await;
    folder_result_fields(&empty_arch);
    assert_eq!(empty_arch["operation"], "archive_folder");
    assert_eq!(empty_arch["status"], "unchanged");
    assert_eq!(empty_arch["affected_document_ids"], json!([]));
    assert_eq!(empty_arch["unchanged_document_count"], 0);

    let arch_res = call(
        &session,
        "archive_library_folder",
        json!({
            "operation_key": "arch-subtree",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "archived": true
        }),
    )
    .await;
    folder_result_fields(&arch_res);
    assert_eq!(arch_res["status"], "applied");
    assert_eq!(arch_res["archived"], true);
    let mut expected_ids = vec![
        doc_top.id.clone(),
        doc_nested.id.clone(),
        doc_imm.id.clone(),
    ];
    expected_ids.sort();
    assert_eq!(arch_res["affected_document_ids"], json!(expected_ids));
    assert_eq!(arch_res["unchanged_document_count"], 0);
    for id in &expected_ids {
        assert!(runtime.store.read_meta(id).unwrap().archived, "{id}");
    }
    assert!(!runtime.store.read_meta(&doc_focus.id).unwrap().archived);
    assert!(runtime.folders.folder(&other_root.id).unwrap().is_some());
    assert!(runtime
        .folders
        .folder(&child_of_target.id)
        .unwrap()
        .is_some());

    let arch_again = call(
        &session,
        "archive_library_folder",
        json!({
            "operation_key": "arch-again",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "archived": true
        }),
    )
    .await;
    assert_eq!(arch_again["status"], "unchanged");
    assert_eq!(arch_again["affected_document_ids"], json!([]));
    assert_eq!(arch_again["unchanged_document_count"], 3);

    let unarch_res = call(
        &session,
        "archive_library_folder",
        json!({
            "operation_key": "unarch-subtree",
            "identity_ref": runtime.fingerprint,
            "folder_id": other_root.id,
            "archived": false
        }),
    )
    .await;
    assert_eq!(unarch_res["status"], "applied");
    assert_eq!(unarch_res["archived"], false);
    assert_eq!(unarch_res["affected_document_ids"], json!(expected_ids));
    for id in &expected_ids {
        assert!(!runtime.store.read_meta(id).unwrap().archived, "{id}");
    }

    // Unsettled create_library_folder crash-recovery replay uses exact staged_id.
    let staged_id = "fld-11112222333344445555666677778888";
    let recover_args = json!({
        "operation_key": "recover-create",
        "identity_ref": runtime.fingerprint,
        "name": "Recovered",
        "parent_id": null
    });
    store
        .update_conversation(&view.id, |r| {
            r.operations.insert(
                "recover-create".into(),
                Journal {
                    arguments: json!({"name": "create_library_folder", "arguments": recover_args}),
                    result: json!({
                        "operation": "create_folder",
                        "status": "applied",
                        "identity_ref": runtime.fingerprint,
                        "folder_id": staged_id,
                        "created_id": staged_id,
                        "name": "Recovered",
                        "parent_id": null,
                        "path": "Recovered",
                        "archived": null,
                        "affected_document_ids": [],
                        "unchanged_document_count": 0,
                        "reason": null
                    }),
                    settled: false,
                    staged_id: Some(staged_id.into()),
                },
            );
            Ok(())
        })
        .unwrap();
    let recovered = call(&session, "create_library_folder", recover_args.clone()).await;
    assert_eq!(recovered["status"], "applied");
    assert_eq!(recovered["created_id"], staged_id);
    assert!(runtime.folders.folder(staged_id).unwrap().is_some());
    assert_eq!(
        call(&session, "create_library_folder", recover_args).await["created_id"],
        staged_id
    );

    // After an admitted open_library_document, all folder tools refuse.
    let open_res = admitted_call(
        &store,
        &view,
        &session,
        "open_library_document",
        json!({
            "operation_key": "open-lock-folders",
            "identity_ref": runtime.fingerprint,
            "document_id": doc_root.id,
            "expected_revision": runtime.store.version_token(&doc_root.id).unwrap().encode()
        }),
    )
    .await;
    assert_eq!(open_res["status"], "applied", "{open_res}");
    for (tool, args) in [
        (
            "create_library_folder",
            json!({"operation_key":"after-open-c","identity_ref":runtime.fingerprint,"name":"Late","parent_id":null}),
        ),
        (
            "rename_library_folder",
            json!({"operation_key":"after-open-r","identity_ref":runtime.fingerprint,"folder_id":other_root.id,"name":"Late"}),
        ),
        (
            "move_library_folder",
            json!({"operation_key":"after-open-m","identity_ref":runtime.fingerprint,"folder_id":other_root.id,"parent_id":null}),
        ),
        (
            "archive_library_folder",
            json!({"operation_key":"after-open-a","identity_ref":runtime.fingerprint,"folder_id":other_root.id,"archived":true}),
        ),
    ] {
        let refused = call(&session, tool, args).await;
        folder_result_fields(&refused);
        assert_eq!(refused["status"], "refused", "{tool}: {refused}");
        assert!(refused["reason"]
            .as_str()
            .unwrap()
            .contains("already opened"));
    }
}

#[tokio::test]
async fn ut_pap_1276_library_mentions_scope_and_context() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1276
    // COUNTEREXAMPLE: a foreign/invalid mention enters context() or permitted,
    // or a valid cross-folder @-mentioned document cannot be moved by move_library_document.
    let (_dir, state) = environment().await;
    let first_fp = state.identities.current().fingerprint.clone();
    let foreign_fp = state
        .identities
        .create("Foreign")
        .await
        .unwrap()
        .fingerprint;
    state.identities.select(&foreign_fp).await.unwrap();
    let foreign_doc = state
        .identities
        .current()
        .store
        .create("Foreign Mention", "plain", "")
        .unwrap();
    let foreign_folder = state
        .identities
        .current()
        .folders
        .create(None, "Foreign Folder")
        .unwrap();
    state.identities.select(&first_fp).await.unwrap();

    let runtime = state.identities.current();
    let focus = runtime.folders.create(None, "Inbox").unwrap();
    let source_folder = runtime.folders.create(None, "Research").unwrap();
    let dest_folder = runtime.folders.create(None, "Archive Box").unwrap();
    let doc_in_focus = runtime
        .store
        .create("Focused Note", "plain", "<p>Focus</p>")
        .unwrap();
    runtime
        .folders
        .assign(&doc_in_focus.id, Some(&focus.id))
        .unwrap();
    let doc_elsewhere = runtime
        .store
        .create("Cross Folder Doc", "plain", "<p>Elsewhere</p>")
        .unwrap();
    runtime
        .folders
        .assign(&doc_elsewhere.id, Some(&source_folder.id))
        .unwrap();

    let store = runtime.library_conversation.clone();
    let opened = store.open().unwrap();
    let view = store
        .bind(
            &opened.id,
            opened.binding_generation,
            Some(focus.id.clone()),
            String::new(),
            vec![doc_in_focus.id.clone()],
            &runtime,
        )
        .unwrap();
    let mentions = vec![
        format!("document://library/{}", doc_elsewhere.id),
        format!("document://library/{}", doc_elsewhere.id),
        format!("folder://library/{}", dest_folder.id),
        format!("document://library/{}", foreign_doc.id),
        format!("folder://library/{}", foreign_folder.id),
        "document://library/../bad".to_string(),
        "document://library/missing-doc".to_string(),
        "folder://library/missing-folder".to_string(),
    ];
    let session = store
        .begin_with_mentions(state.clone(), &view.id, view.binding_generation, &mentions)
        .unwrap();
    assert!(session.instructions().contains("mentioned_items"));
    let ctx_val: Value = serde_json::from_str(&session.context()).unwrap();
    let items = ctx_val["mentioned_items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{ctx_val}");
    assert_eq!(items[0]["kind"], "document");
    assert_eq!(items[0]["document_id"], doc_elsewhere.id);
    assert_eq!(items[0]["title"], "Cross Folder Doc");
    assert_eq!(items[0]["path"], "Research");
    assert_eq!(items[1]["kind"], "folder");
    assert_eq!(items[1]["folder_id"], dest_folder.id);
    assert_eq!(items[1]["name"], "Archive Box");
    assert_eq!(items[1]["path"], "Archive Box");

    // Moving the cross-folder @-mentioned document succeeds even though binding was focused on Inbox + doc_in_focus.
    let moved = call(
        &session,
        "move_library_document",
        json!({
            "operation_key": "move-mentioned-doc",
            "identity_ref": runtime.fingerprint,
            "document_id": doc_elsewhere.id,
            "expected_revision": runtime.store.version_token(&doc_elsewhere.id).unwrap().encode(),
            "folder_id": dest_folder.id
        }),
    )
    .await;
    assert_eq!(moved["status"], "applied", "{moved}");
    assert_eq!(
        runtime
            .folders
            .folder_for(&doc_elsewhere.id)
            .unwrap()
            .as_deref(),
        Some(dest_folder.id.as_str())
    );
}

#[tokio::test]
async fn ut_pap_1279_create_library_document_version_lifecycle() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1279
    // COUNTEREXAMPLE: `create_library_document_version` exposes write access to helpers
    // or after Open, mints duplicate Version 1 on unchanged content, skips revision/scope/
    // immutability checks, or fails to replay settled results for identical operation_key retries.
    let (_dir, state) = environment().await;
    let runtime = state.identities.current();
    let folder = runtime.folders.create(None, "Scoped").unwrap();
    let other_folder = runtime.folders.create(None, "Outside").unwrap();
    let doc = runtime.store.create("Quarterly Memo", "plain", "").unwrap();
    runtime
        .store
        .update(&doc.id, None, Some("<p>Initial memo</p>"), "", None)
        .unwrap();
    runtime.folders.assign(&doc.id, Some(&folder.id)).unwrap();
    let outside = runtime.store.create("Other Memo", "plain", "").unwrap();
    runtime
        .folders
        .assign(&outside.id, Some(&other_folder.id))
        .unwrap();

    let signer_dir = tempfile::tempdir().unwrap();
    let signer = crate::ledger::identity::NodeIdentity::load_or_generate(
        &signer_dir.path().join("node.key"),
    )
    .unwrap();
    let recv_html = "<!doctype html><html><head><title>Recv</title></head><body data-papyrus-body><p>Read only</p></body></html>";
    let recv_entry = crate::ledger::Ledger::new(signer_dir.path().join("recv.jsonl"))
        .record(
            &signer,
            "recv-lib-fixture",
            recv_html.as_bytes(),
            "2026-12-22T10:00:00Z".into(),
        )
        .unwrap();
    let recv_artifact = crate::ledger::proof::embed(recv_html, &recv_entry).unwrap();
    let received = runtime
        .store
        .import_received(recv_artifact.as_bytes(), "plain", "")
        .unwrap();
    runtime
        .folders
        .assign(&received.id, Some(&folder.id))
        .unwrap();

    let store = runtime.library_conversation.clone();
    let view = store.open().unwrap();
    let view = store
        .bind(
            &view.id,
            view.binding_generation,
            Some(folder.id.clone()),
            String::new(),
            vec![],
            &runtime,
        )
        .unwrap();
    let session = store
        .begin(state.clone(), &view.id, view.binding_generation)
        .unwrap();
    let helper = session.helper_snapshot();
    assert!(session
        .tools()
        .iter()
        .any(|t| t.name == "create_library_document_version"));
    assert!(!helper
        .tools()
        .iter()
        .any(|t| t.name == "create_library_document_version"));
    assert!(session
        .instructions()
        .contains("create_library_document_version"));

    let rev = |id: &str| runtime.store.version_token(id).unwrap().encode();

    // Create Version 0.
    let args_v0 = json!({
        "operation_key": "ver-0",
        "identity_ref": runtime.fingerprint,
        "document_id": doc.id,
        "expected_revision": rev(&doc.id),
    });
    let created = call(&session, "create_library_document_version", args_v0.clone()).await;
    assert_eq!(created["operation"], "create_version", "{created}");
    assert_eq!(created["status"], "applied", "{created}");
    assert_eq!(created["version"], 0, "{created}");
    assert!(created["index"].as_u64().is_some(), "{created}");
    assert!(created["content_hash"].as_str().is_some(), "{created}");
    assert!(created["timestamp"].as_str().is_some(), "{created}");
    assert!(created["export"].is_object(), "{created}");
    let v0_index = created["index"].as_u64().unwrap();
    let artifact = runtime.store.read_published(&doc.id, v0_index).unwrap();
    assert_eq!(
        crate::ledger::proof::verify_presented(artifact.as_bytes()).verdict,
        crate::ledger::proof::Verdict::Verified
    );

    // Identical retry replays exact settled result.
    let replay = call(&session, "create_library_document_version", args_v0.clone()).await;
    assert_eq!(replay, created);

    // Reusing key with different arguments refuses.
    let conflict = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-0",
            "identity_ref": runtime.fingerprint,
            "document_id": outside.id,
            "expected_revision": rev(&outside.id),
        }),
    )
    .await;
    assert_eq!(conflict["status"], "refused", "{conflict}");

    // Distinct key with unchanged content returns unchanged without minting Version 1.
    let unchanged_args = json!({
        "operation_key": "ver-unchanged",
        "identity_ref": runtime.fingerprint,
        "document_id": doc.id,
        "expected_revision": rev(&doc.id),
    });
    let unchanged = call(
        &session,
        "create_library_document_version",
        unchanged_args.clone(),
    )
    .await;
    assert_eq!(unchanged["operation"], "create_version", "{unchanged}");
    assert_eq!(unchanged["status"], "unchanged", "{unchanged}");
    assert_eq!(unchanged["version"], 0, "{unchanged}");
    assert_eq!(runtime.ledger.versions_for(&doc.id).unwrap().len(), 1);

    // Edit document and create Version 1.
    let stale_rev = rev(&doc.id);
    runtime
        .store
        .update(&doc.id, None, Some("<p>Edited memo</p>"), "", None)
        .unwrap();
    // Stale revision refuses.
    let stale = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-stale",
            "identity_ref": runtime.fingerprint,
            "document_id": doc.id,
            "expected_revision": stale_rev,
        }),
    )
    .await;
    assert_eq!(stale["status"], "refused", "{stale}");
    // Replaying the earlier unchanged key still replays the exact settled unchanged result.
    let unchanged_replay = call(&session, "create_library_document_version", unchanged_args).await;
    assert_eq!(unchanged_replay, unchanged);

    let v1 = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-1",
            "identity_ref": runtime.fingerprint,
            "document_id": doc.id,
            "expected_revision": rev(&doc.id),
        }),
    )
    .await;
    assert_eq!(v1["status"], "applied", "{v1}");
    assert_eq!(v1["version"], 1, "{v1}");
    assert_eq!(runtime.ledger.versions_for(&doc.id).unwrap().len(), 2);

    // Refusals: immutable, out-of-scope, foreign identity, helper snapshot, post-Open.
    let imm = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-imm",
            "identity_ref": runtime.fingerprint,
            "document_id": received.id,
            "expected_revision": rev(&received.id),
        }),
    )
    .await;
    assert_eq!(imm["status"], "refused", "{imm}");
    let out = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-out",
            "identity_ref": runtime.fingerprint,
            "document_id": outside.id,
            "expected_revision": rev(&outside.id),
        }),
    )
    .await;
    assert_eq!(out["status"], "refused", "{out}");
    let foreign = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-foreign",
            "identity_ref": "foreign-identity",
            "document_id": doc.id,
            "expected_revision": rev(&doc.id),
        }),
    )
    .await;
    assert_eq!(foreign["status"], "refused", "{foreign}");

    let (helper_raw, helper_failed) = helper
        .domain()
        .dispatch(&ToolCall {
            id: "helper-ver".into(),
            name: "create_library_document_version".into(),
            arguments: json!({
                "operation_key": "ver-helper",
                "identity_ref": runtime.fingerprint,
                "document_id": doc.id,
                "expected_revision": rev(&doc.id),
            }),
            meta: None,
        })
        .await
        .unwrap();
    let helper_val: Value = serde_json::from_str(&helper_raw).unwrap();
    assert!(
        helper_failed && helper_val["status"] == "refused",
        "{helper_val}"
    );

    let (opened, _) = decided_open(
        &store,
        &view,
        &session,
        json!({
            "operation_key": "open-before-ver",
            "identity_ref": runtime.fingerprint,
            "document_id": doc.id,
            "expected_revision": rev(&doc.id),
        }),
        true,
    )
    .await;
    assert_eq!(opened["status"], "applied", "{opened}");
    let after_open = call(
        &session,
        "create_library_document_version",
        json!({
            "operation_key": "ver-after-open",
            "identity_ref": runtime.fingerprint,
            "document_id": doc.id,
            "expected_revision": rev(&doc.id),
        }),
    )
    .await;
    assert_eq!(after_open["status"], "refused", "{after_open}");
}

#[tokio::test]
async fn ut_pap_660_library_workspace_current_get_works_read_only() {
    // CONFORMANCE: REQ-PAP-359 / UT-PAP-660
    // COUNTEREXAMPLE: GET /api/library/workspaces/current creates workspace.json
    // or refuses with 409 when protected storage is read-only.
    let (dir, state) = environment().await;
    let runtime = state.identities.current();
    let workspace_file = runtime
        .profile_dir
        .join("library-workspaces/workspace.json");
    assert!(!workspace_file.exists());

    // Without an existing workspace.json, inspect_current returns an empty-ID
    // in-memory view without writing to disk.
    let inspected = runtime.library_conversation.inspect_current().unwrap();
    assert_eq!(inspected.id, "");
    assert_eq!(inspected.identity_ref, runtime.fingerprint);
    assert_eq!(inspected.binding_generation, 0);
    assert!(
        !workspace_file.exists(),
        "inspect_current must never create workspace.json"
    );

    // After open(), inspect_current returns the saved view without bumping
    // binding_generation or changing file bytes.
    let opened = runtime.library_conversation.open().unwrap();
    let bytes_before = std::fs::read(&workspace_file).unwrap();
    let again = runtime.library_conversation.inspect_current().unwrap();
    assert_eq!(again, opened);
    assert_eq!(std::fs::read(&workspace_file).unwrap(), bytes_before);
    let _ = dir;
}
