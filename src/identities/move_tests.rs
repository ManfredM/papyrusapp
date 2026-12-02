//! UT-PAP-936 (DET-PAP-392, REQ-PAP-392): moving folders and documents
//! between two real profiles of one registry (issue #1488).

use super::move_documents::{HANDED_OVER, MOVE_FAULT, PROGRESS_STEPS};
use super::*;
use crate::store::{DocumentMeta, StoreError};
use std::collections::BTreeMap;
use tempfile::TempDir;

const CSS: &str = "body { color: rgb(1 2 3); }";

fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = crate::library_fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if entry.file_name() == "derived" {
                continue;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .to_string();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, crate::library_fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn op(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02x}")
}

fn folder_request(id: &str, parent: Option<&str>) -> MoveRequest {
    MoveRequest {
        subject: MoveSubject {
            kind: MoveSubjectKind::Folder,
            id: id.into(),
        },
        destination_parent: parent.map(str::to_string),
    }
}

fn document_request(id: &str, parent: Option<&str>) -> MoveRequest {
    MoveRequest {
        subject: MoveSubject {
            kind: MoveSubjectKind::Document,
            id: id.into(),
        },
        destination_parent: parent.map(str::to_string),
    }
}

fn reasons(error: MoveError) -> Vec<&'static str> {
    match error {
        MoveError::Refused(refusals) => refusals.into_iter().map(|r| r.reason).collect(),
        other => panic!("expected a refusal, got {other}"),
    }
}

async fn start(dir: &Path) -> IdentityRegistry {
    IdentityRegistry::start(dir, Transport::Disabled)
        .await
        .unwrap()
}

/// An authored document with every package file a move must sort.
fn authored(runtime: &IdentityRuntime, title: &str) -> DocumentMeta {
    let meta = runtime.store.create(title, "plain", CSS).unwrap();
    runtime
        .store
        .update(
            &meta.id,
            None,
            Some(&format!("<h1>{title}</h1>")),
            CSS,
            None,
        )
        .unwrap();
    let package = runtime.store.package_dir(&meta.id);
    for (name, bytes) in [
        ("chat.json", b"[{\"sentinel\":\"chat\"}]".as_slice()),
        (
            "usage.json",
            b"{\"input\":[],\"thinking\":[],\"cache\":[],\"output\":[]}",
        ),
    ] {
        crate::library_fs::write(package.join(name), bytes).unwrap();
    }
    runtime.store.read_meta(&meta.id).unwrap()
}

/// A verified received original, signed by another identity.
fn received(runtime: &IdentityRuntime, author: &Path) -> DocumentMeta {
    std::fs::create_dir_all(author).unwrap();
    let key =
        crate::ledger::identity::NodeIdentity::load_or_generate(&author.join("node.key")).unwrap();
    let ledger = crate::ledger::Ledger::new(author.join("ledger.jsonl"));
    let canonical = crate::share::canonical_html(
        "<!doctype html><html><head><title>Received</title></head><body data-papyrus-body><p>From afar</p></body></html>",
    );
    let entry = ledger
        .record(
            &key,
            "remote-doc-1",
            canonical.as_bytes(),
            "2026-11-12T09:00:00Z".into(),
        )
        .unwrap();
    let artifact = crate::ledger::proof::embed(&canonical, &entry).unwrap();
    runtime
        .store
        .import_received(artifact.as_bytes(), "plain", CSS)
        .unwrap()
}

// CONFORMANCE: REQ-PAP-392 / UT-PAP-936
// COUNTEREXAMPLE: a moved document gets a new id or stays in the source, loses its chat or history, carries published artifacts, sources or file access into the target, a same-name folder is duplicated instead of merged, or a replay moves twice.
#[tokio::test]
async fn ut_pap_936_folder_move_carries_exactly_and_merges() {
    let dir = TempDir::new().unwrap();
    let registry = start(dir.path()).await;
    let source = registry.current();
    let target_view = registry.create("Work").await.unwrap();
    let target_fp = target_view.fingerprint.clone();
    let source_profile = profile_dir(dir.path(), &source.fingerprint);
    let target_profile = profile_dir(dir.path(), &target_fp);

    // Source: A / B / C, one document at each level.
    let a = source.folders.create(None, "Atlas").unwrap();
    let b = source.folders.create(Some(&a.id), "Briefs").unwrap();
    let c = source.folders.create(Some(&b.id), "Cases").unwrap();
    let d1 = authored(&source, "Plan");
    let d2 = authored(&source, "Notes");
    source.store.set_archived(&d2.id, true, None).unwrap();
    let d3 = received(&source, &dir.path().join("remote-author"));
    source.folders.assign(&d1.id, Some(&a.id)).unwrap();
    source.folders.assign(&d2.id, Some(&b.id)).unwrap();
    source.folders.assign(&d3.id, Some(&c.id)).unwrap();
    // d1 is published, shared, exported and has sources and file access.
    let d1_package = source.store.package_dir(&d1.id);
    let published = source
        .ledger
        .record(
            &source.identity,
            &d1.id,
            b"published bytes",
            "2026-11-12T09:30:00Z".into(),
        )
        .unwrap();
    crate::library_fs::create_dir_all(d1_package.join("published")).unwrap();
    crate::library_fs::write(d1_package.join("published/0.html"), b"signed sentinel").unwrap();
    crate::library_fs::write(d1_package.join("sources.json"), b"[]").unwrap();
    crate::library_fs::write(d1_package.join("source-access.json"), b"{}").unwrap();
    source
        .shares
        .record_peer(&d1.id, 0, published.index, &"e".repeat(64))
        .unwrap();
    source
        .exports
        .arm(&d1.id, "/tmp/out", "Plan.html", &published.content_hash, 0)
        .unwrap();

    // Target: Projects / Atlas (same name, other case) already holds "Plan".
    let target = registry.document_services_for(&target_fp).await.unwrap();
    let projects = target.folders.create(None, "Projects").unwrap();
    let existing_atlas = target.folders.create(Some(&projects.id), "ATLAS").unwrap();
    let neighbour = target.store.create("Plan", "plain", CSS).unwrap();
    target
        .folders
        .assign(&neighbour.id, Some(&existing_atlas.id))
        .unwrap();

    let request = folder_request(&a.id, Some(&projects.id));
    let source_before = snapshot(&source_profile);
    let target_before = snapshot(&target_profile);
    let preview = registry.preview_move(&target_fp, &request).await.unwrap();
    assert_eq!(
        snapshot(&source_profile),
        source_before,
        "preview changes nothing"
    );
    assert_eq!(
        snapshot(&target_profile),
        target_before,
        "preview changes nothing"
    );
    assert_eq!(preview.identity.fingerprint, target_fp);
    assert_eq!(
        (
            preview.folders,
            preview.documents,
            preview.published,
            preview.shared,
            preview.received
        ),
        (3, 3, 1, 1, 1)
    );
    assert_eq!(preview.merges, vec!["Atlas".to_string()]);
    assert_eq!(
        preview.levels, 3,
        "Atlas, Briefs and Cases are three levels"
    );
    let destinations = registry.move_destinations(&target_fp).await.unwrap();
    assert_eq!(
        destinations
            .iter()
            .map(|f| (f.name.as_str(), f.populated))
            .collect::<Vec<_>>(),
        vec![("Projects", true), ("ATLAS", true)],
        "Projects holds ATLAS and ATLAS holds a document"
    );
    assert_eq!(
        preview.not_carried,
        NotCarried {
            sources: 1,
            file_access: 1,
            upload_consents: 0,
            exports: 1
        }
    );
    assert!(preview.refusals.is_empty());

    let carried_before: Vec<(String, BTreeMap<String, Vec<u8>>)> = [&d1, &d2, &d3]
        .iter()
        .map(|meta| {
            (
                meta.id.clone(),
                snapshot(&source.store.package_dir(&meta.id)),
            )
        })
        .collect();
    let metas_before: Vec<DocumentMeta> = [&d1, &d2, &d3]
        .iter()
        .map(|meta| source.store.read_meta(&meta.id).unwrap())
        .collect();
    let ledger_before: BTreeMap<_, _> = source_before
        .iter()
        .filter(|(path, _)| path.starts_with("ledger") || path == &"shares.json")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let result = registry
        .move_to_identity(&target_fp, &op(1), &request)
        .await
        .unwrap();
    assert_eq!(result.disposition, MoveDisposition::Moved);
    assert_eq!(result.identity.fingerprint, target_fp);
    assert_eq!(
        result.folder_id.as_deref(),
        Some(existing_atlas.id.as_str())
    );
    let mut moved = result.documents.clone();
    moved.sort();
    let mut expected_ids = vec![d1.id.clone(), d2.id.clone(), d3.id.clone()];
    expected_ids.sort();
    assert_eq!(moved, expected_ids);
    assert_eq!(
        registry.current().fingerprint,
        source.fingerprint,
        "nothing was selected"
    );

    for ((id, files), before) in carried_before.iter().zip(&metas_before) {
        assert!(matches!(
            source.store.read_meta(id),
            Err(StoreError::NotFound)
        ));
        let after = target.store.read_meta(id).unwrap();
        let target_files = snapshot(&target.store.package_dir(id));
        for name in [
            "document.html",
            "chat.json",
            "history.json",
            "usage.json",
            "received.html",
        ] {
            assert_eq!(target_files.get(name), files.get(name), "{name} of {id}");
        }
        for name in ["published/0.html", "sources.json", "source-access.json"] {
            assert!(!target_files.contains_key(name), "{name} must stay behind");
        }
        let history = snapshot(&source_profile.join(HANDED_OVER).join(op(1)).join(id));
        assert_eq!(
            &history, files,
            "the source keeps every byte of {id} as history"
        );
        let mut expected = before.clone();
        if before.immutable {
            assert!(
                after.handovers.is_empty(),
                "a received original has no hand-over"
            );
        } else {
            assert_eq!(after.handovers.len(), 1);
            let statement = &after.handovers[0];
            assert_eq!(statement.from, source.fingerprint);
            assert_eq!(statement.to, target_fp);
            assert_eq!(
                crate::handover::verify_chain(id, &source.fingerprint, &after.handovers).unwrap(),
                target_fp
            );
            expected.node = target_fp.clone();
            expected.handovers = after.handovers.clone();
        }
        assert_eq!(after, expected, "only node and hand-overs change for {id}");
    }
    let d1_statement = &target.store.read_meta(&d1.id).unwrap().handovers[0];
    assert_eq!(d1_statement.last_version, Some(published.display_version()));
    assert_eq!(
        d1_statement.last_content_hash.as_deref(),
        Some(published.content_hash.as_str())
    );

    // Folders merged, nesting kept, assignments right; the source folders are gone.
    assert_eq!(
        target.folders.children(Some(&projects.id)).unwrap().len(),
        1
    );
    let briefs = target
        .folders
        .child_named(Some(&existing_atlas.id), "Briefs")
        .unwrap()
        .unwrap();
    let cases = target
        .folders
        .child_named(Some(&briefs.id), "Cases")
        .unwrap()
        .unwrap();
    assert_eq!(
        target.folders.folder_for(&d1.id).unwrap(),
        Some(existing_atlas.id.clone())
    );
    assert_eq!(target.folders.folder_for(&d2.id).unwrap(), Some(briefs.id));
    assert_eq!(target.folders.folder_for(&d3.id).unwrap(), Some(cases.id));
    assert_eq!(
        target.folders.folder_for(&neighbour.id).unwrap(),
        Some(existing_atlas.id)
    );
    for folder in [&a, &b, &c] {
        assert!(source.folders.folder(&folder.id).unwrap().is_none());
    }
    // The source's signed history and share records are untouched; the export stopped.
    let source_after = snapshot(&source_profile);
    for (path, bytes) in &ledger_before {
        assert_eq!(source_after.get(path), Some(bytes), "{path} unchanged");
    }
    assert!(source.exports.for_document(&d1.id).unwrap().is_none());

    // A replay answers the completed move and changes nothing.
    let target_after = snapshot(&target_profile);
    let replay = registry
        .move_to_identity(&target_fp, &op(1), &request)
        .await
        .unwrap();
    assert_eq!(replay.disposition, MoveDisposition::Existing);
    assert_eq!(replay.folder_id, result.folder_id);
    assert_eq!(snapshot(&target_profile), target_after);
    // The same operation id for another request is refused.
    let other = document_request(&neighbour.id, None);
    assert_eq!(
        reasons(
            registry
                .move_to_identity(&target_fp, &op(1), &other)
                .await
                .unwrap_err()
        ),
        vec!["operation_reused"]
    );
}

// CONFORMANCE: REQ-PAP-392 / UT-PAP-936
// COUNTEREXAMPLE: a refused move changes a byte in either identity, or a refusal does not name its reason.
#[tokio::test]
async fn ut_pap_936_refusals_change_nothing() {
    let dir = TempDir::new().unwrap();
    let registry = start(dir.path()).await;
    let source = registry.current();
    let target_fp = registry.create("Work").await.unwrap().fingerprint;
    let target = registry.document_services_for(&target_fp).await.unwrap();
    let doc = authored(&source, "Plan");
    let folder = source.folders.create(None, "Atlas").unwrap();
    source.folders.create(Some(&folder.id), "Briefs").unwrap();
    source.folders.assign(&doc.id, Some(&folder.id)).unwrap();
    // A destination four levels deep: Atlas + Briefs would end at six.
    let mut deep = None;
    for name in ["L1", "L2", "L3", "L4"] {
        deep = Some(target.folders.create(deep.as_deref(), name).unwrap().id);
    }
    let profiles = || {
        (
            snapshot(&profile_dir(dir.path(), &source.fingerprint)),
            snapshot(&profile_dir(dir.path(), &target_fp)),
        )
    };
    let before = profiles();

    let source_fp = source.fingerprint.clone();
    let cases: Vec<(&str, MoveRequest, &str)> = vec![
        (
            "active_target",
            folder_request(&folder.id, None),
            source_fp.as_str(),
        ),
        (
            "too_deep",
            folder_request(&folder.id, deep.as_deref()),
            target_fp.as_str(),
        ),
        (
            "subject_not_found",
            folder_request("missing", None),
            target_fp.as_str(),
        ),
        (
            "destination_not_found",
            folder_request(&folder.id, Some("missing")),
            target_fp.as_str(),
        ),
    ];
    for (n, (reason, request, fingerprint)) in cases.into_iter().enumerate() {
        let error = registry
            .move_to_identity(fingerprint, &op(10 + n as u8), &request)
            .await
            .unwrap_err();
        assert_eq!(reasons(error), vec![reason]);
        assert_eq!(profiles(), before, "{reason} changed nothing");
    }
    let unknown = registry
        .move_to_identity(&"0".repeat(64), &op(20), &folder_request(&folder.id, None))
        .await
        .unwrap_err();
    assert_eq!(reasons(unknown), vec!["unknown_target"]);

    // A live conversation turn.
    let turn = source.turn_stops.register(&doc.id);
    let busy = registry
        .move_to_identity(&target_fp, &op(21), &document_request(&doc.id, None))
        .await
        .unwrap_err();
    assert_eq!(reasons(busy), vec!["document_busy"]);
    drop(turn);
    // An unsettled delivery.
    let job = crate::deliveries::new_job(
        crate::deliveries::DeliveryKind::Send,
        "e".repeat(64),
        "Ada",
        crate::deliveries::DeliveryPayload::Send {
            document_id: doc.id.clone(),
            document_title: "Plan".into(),
            version: Some(0),
            publication_index: Some(0),
        },
        "2026-11-12T09:00:00Z",
    );
    let job = source.deliveries.enqueue(job).unwrap();
    let before = profiles();
    let pending = registry
        .move_to_identity(&target_fp, &op(22), &document_request(&doc.id, None))
        .await
        .unwrap_err();
    assert_eq!(reasons(pending), vec!["delivery_pending"]);
    assert_eq!(profiles(), before);
    source.deliveries.cancel(&job.id, None).unwrap();
    // The target already holds a package with the id.
    crate::library_fs::create_dir_all(target.store.package_dir(&doc.id)).unwrap();
    let before = profiles();
    let conflict = registry
        .move_to_identity(&target_fp, &op(23), &document_request(&doc.id, None))
        .await
        .unwrap_err();
    assert_eq!(reasons(conflict), vec!["conflict"]);
    assert_eq!(profiles(), before);
}

// CONFORMANCE: REQ-PAP-392 / UT-PAP-936
// COUNTEREXAMPLE: after an interruption a document is in both libraries or in neither, a retry or restart duplicates it, or recovery signs again.
#[tokio::test]
async fn ut_pap_936_interrupted_moves_finish_once() {
    for (n, step) in ["staged", "retired", "promoted"].into_iter().enumerate() {
        let dir = TempDir::new().unwrap();
        let (source_fp, target_fp, ids, folder_id) = {
            let registry = start(dir.path()).await;
            let source = registry.current();
            let target_fp = registry.create("Work").await.unwrap().fingerprint;
            let folder = source.folders.create(None, "Atlas").unwrap();
            let ids: Vec<String> = ["One", "Two"]
                .iter()
                .map(|title| {
                    let meta = authored(&source, title);
                    source.folders.assign(&meta.id, Some(&folder.id)).unwrap();
                    meta.id
                })
                .collect();
            MOVE_FAULT.with(|fault| *fault.borrow_mut() = Some(step));
            let error = registry
                .move_to_identity(&target_fp, &op(n as u8), &folder_request(&folder.id, None))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(step), "{error}");
            if step == "staged" {
                // Retry with the same operation id in the same session.
                let done = registry
                    .move_to_identity(&target_fp, &op(n as u8), &folder_request(&folder.id, None))
                    .await
                    .unwrap();
                assert_eq!(done.disposition, MoveDisposition::Moved);
            }
            (source.fingerprint.clone(), target_fp, ids, folder.id)
        };
        // A restart finishes whatever is pending.
        let registry = start(dir.path()).await;
        let source = registry.document_services_for(&source_fp).await.unwrap();
        let target = registry.document_services_for(&target_fp).await.unwrap();
        for id in &ids {
            assert!(
                matches!(source.store.read_meta(id), Err(StoreError::NotFound)),
                "{step}: {id} left the source"
            );
            let meta = target.store.read_meta(id).unwrap();
            assert_eq!(meta.handovers.len(), 1, "{step}: signed exactly once");
            assert_eq!(meta.node, target_fp);
            assert!(target.folders.folder_for(id).unwrap().is_some());
        }
        assert_eq!(
            target.store.list().unwrap().len(),
            ids.len(),
            "{step}: no duplicates"
        );
        assert!(source.folders.folder(&folder_id).unwrap().is_none());
        let journal = crate::library_fs::read_to_string(
            profile_dir(dir.path(), &target_fp).join("move-journal.json"),
        )
        .unwrap();
        assert!(
            journal.contains("\"complete\""),
            "{step}: journal completed"
        );
        assert!(
            !journal.contains("\"pending\""),
            "{step}: nothing left pending"
        );
    }
}

// CONFORMANCE: REQ-PAP-392 / UT-PAP-936
// COUNTEREXAMPLE: moving a document back breaks its chain or gives it a new id.
#[tokio::test]
async fn ut_pap_936_moving_back_extends_the_chain() {
    let dir = TempDir::new().unwrap();
    let registry = start(dir.path()).await;
    let first = registry.current();
    let second_fp = registry.create("Work").await.unwrap().fingerprint;
    let doc = authored(&first, "Plan");
    registry
        .move_to_identity(&second_fp, &op(1), &document_request(&doc.id, None))
        .await
        .unwrap();
    registry.select(&second_fp).await.unwrap();
    registry
        .move_to_identity(&first.fingerprint, &op(2), &document_request(&doc.id, None))
        .await
        .unwrap();
    let back = registry
        .document_services_for(&first.fingerprint)
        .await
        .unwrap()
        .store
        .read_meta(&doc.id)
        .unwrap();
    assert_eq!(back.id, doc.id);
    assert_eq!(back.node, first.fingerprint);
    assert_eq!(back.handovers.len(), 2);
    assert_eq!(
        crate::handover::verify_chain(&doc.id, &first.fingerprint, &back.handovers).unwrap(),
        first.fingerprint
    );
    let second = registry.document_services_for(&second_fp).await.unwrap();
    assert!(matches!(
        second.store.read_meta(&doc.id),
        Err(StoreError::NotFound)
    ));
}

// CONFORMANCE: REQ-PAP-392 / UT-PAP-949
// COUNTEREXAMPLE: a running move reports nothing a dialog could show, skips
// or repeats a document, or leaves its progress behind after it ends.
#[tokio::test]
async fn ut_pap_949_a_move_reports_each_document_then_forgets() {
    let dir = TempDir::new().unwrap();
    let registry = start(dir.path()).await;
    let source = registry.current();
    let target_fp = registry.create("Work").await.unwrap().fingerprint;
    let folder = source.folders.create(None, "Atlas").unwrap();
    for title in ["One", "Two", "Three"] {
        let meta = authored(&source, title);
        source.folders.assign(&meta.id, Some(&folder.id)).unwrap();
    }
    PROGRESS_STEPS.with(|steps| steps.borrow_mut().clear());
    registry
        .move_to_identity(&target_fp, &op(49), &folder_request(&folder.id, None))
        .await
        .unwrap();
    let steps = PROGRESS_STEPS.with(|steps| std::mem::take(&mut *steps.borrow_mut()));
    assert_eq!(steps, [(0, 0), (0, 3), (0, 3), (1, 3), (2, 3), (3, 3)]);
    assert_eq!(registry.move_progress(&op(49)), None);
    // A refused move also leaves nothing behind.
    let refused = registry
        .move_to_identity(
            &source.fingerprint,
            &op(50),
            &folder_request(&folder.id, None),
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(registry.move_progress(&op(50)), None);
}
