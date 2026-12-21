//! Identity capability unit evidence.

use super::first_open::FirstOpenGuide;
use super::*;
use crate::ledger::Ledger;
use std::collections::BTreeMap;
use tempfile::TempDir;

/// Exact recursive snapshot: relative path → file bytes (directories are
/// present implicitly through their children; empty dirs map to marker).
fn tree_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let entries = match crate::library_fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        let mut any = false;
        for entry in entries.flatten() {
            // Derived acceleration may legitimately finish a background rebuild
            // while an identity operation is being checked. Identity invariants
            // compare authoritative profile bytes, never disposable indexes.
            if entry.file_name() == "derived" {
                continue;
            }
            any = true;
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .expect("child of root")
                .to_string_lossy()
                .to_string();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, crate::library_fs::read(&path).expect("readable file"));
            }
        }
        if !any && dir != root {
            let rel = dir
                .strip_prefix(root)
                .expect("child of root")
                .to_string_lossy()
                .to_string();
            out.insert(format!("{rel}/"), Vec::new());
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn root_entries(data_dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = crate::library_fs::read_dir(data_dir)
        .expect("data dir listing")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != ".DS_Store")
        .collect();
    names.sort();
    names
}

fn build_legacy_fixture(data_dir: &Path) -> String {
    let identity = NodeIdentity::load_or_generate(&data_dir.join("node.key")).expect("key");
    let fingerprint = identity.fingerprint();
    crate::library_fs::write(data_dir.join("ledger.jsonl"), b"{\"entry\":0}\n").unwrap();
    crate::library_fs::write(data_dir.join("peers.json"), b"[]").unwrap();
    crate::library_fs::write(data_dir.join("authors.json"), b"{}").unwrap();
    crate::library_fs::create_dir_all(data_dir.join("inbox")).unwrap();
    crate::library_fs::write(data_dir.join("inbox").join("index.json"), b"[]").unwrap();
    crate::library_fs::create_dir_all(data_dir.join("reviews")).unwrap();
    crate::library_fs::write(data_dir.join("reviews").join("local.json"), b"{}").unwrap();
    crate::library_fs::create_dir_all(data_dir.join("documents").join("d1")).unwrap();
    crate::library_fs::write(
        data_dir.join("documents").join("d1").join("document.html"),
        b"<html><body>legacy</body></html>",
    )
    .unwrap();
    // Device-local files that must never be treated as identity-scoped.
    crate::library_fs::write(data_dir.join(".papyrus.lock"), b"").unwrap();
    crate::library_fs::write(data_dir.join(".runtime-session.json"), b"{}").unwrap();
    fingerprint
}

async fn start_registry(data_dir: &Path) -> IdentityRegistry {
    IdentityRegistry::start(data_dir, Transport::Disabled)
        .await
        .expect("registry starts")
}

#[tokio::test]
async fn ut_pap_517_cross_identity_copy_projection_is_exact() {
    // CONFORMANCE: REQ-PAP-288 / UT-PAP-517
    // COUNTEREXAMPLE: a copied document keeps the source identity/id/timestamps,
    // loses body/design/pedigree/state, inherits a package sidecar, mutates the
    // source, duplicates on retry, or accepts a stale/current/missing target.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let source_runtime = registry.current();
    let source_identity = source_runtime.fingerprint.clone();
    let target = registry.create("Research").await.unwrap();
    let bystander = registry.create("Bystander").await.unwrap();
    let css = "body { color: rgb(17 34 51); }";

    let ancestor = source_runtime
        .store
        .create("Ancestor", "plain", css)
        .unwrap();
    source_runtime
        .store
        .update(
            &ancestor.id,
            None,
            Some("<main><h1>Distinctive</h1><img src=\"data:image/png;base64,AAE=\"><input data-papyrus-state-id=\"choice\" value=\"retained\"></main>"),
            css,
            None,
        )
        .unwrap();
    let source = source_runtime
        .store
        .clone_document(&ancestor.id, css)
        .unwrap();
    source_runtime
        .store
        .update(&source.id, Some("Transfer candidate"), None, css, None)
        .unwrap();
    let source_document = source_runtime.store.read(&source.id).unwrap();
    let expected = source_runtime.store.version_token(&source.id).unwrap();

    let source_package = source_runtime.store.dir(&source.id);
    crate::library_fs::write(
        source_package.join("chat.json"),
        b"[{\"sentinel\":\"chat\"}]",
    )
    .unwrap();
    crate::library_fs::write(
        source_package.join("history.json"),
        b"{\"sentinel\":\"history\"}",
    )
    .unwrap();
    crate::library_fs::create_dir_all(source_package.join("published")).unwrap();
    crate::library_fs::write(source_package.join("published/9.html"), b"signed sentinel").unwrap();
    registry.select(&bystander.fingerprint).await.unwrap();
    let source_before = tree_snapshot(&profile_dir(dir.path(), &source_identity));
    let bystander_before = tree_snapshot(&profile_dir(dir.path(), &bystander.fingerprint));

    // CONFORMANCE: REQ-PAP-090 / UT-PAP-068
    // COUNTEREXAMPLE: copy reads from the selected bystander instead of its source owner.
    let result = registry
        .copy_document(
            &source.id,
            &target.fingerprint,
            "123e4567-e89b-42d3-a456-426614174000",
            &expected,
            css,
        )
        .await
        .unwrap();
    assert_eq!(registry.current().fingerprint, bystander.fingerprint);
    assert_eq!(result.disposition, CopyDisposition::Created, "disposition");
    assert_eq!(
        result.identity.fingerprint, target.fingerprint,
        "identity fingerprint"
    );
    assert_eq!(
        result.identity.display_name, "Research",
        "identity display name"
    );
    assert!(!result.identity.active, "target remains inactive");

    let copied = &result.document;
    assert!(
        copied
            .id
            .starts_with(&format!("{}-", &target.fingerprint[..8])),
        "destination id prefix"
    );
    assert_ne!(copied.id, source.id, "fresh destination id");
    assert_eq!(copied.node, target.fingerprint, "destination author");
    assert_eq!(copied.title, "Copy of Transfer candidate", "copy title");
    assert_eq!(copied.design, source_document.meta.design, "design");
    assert!(!copied.created.is_empty(), "created timestamp");
    assert!(!copied.modified.is_empty(), "modified timestamp");
    assert_ne!(
        copied.created, source_document.meta.created,
        "fresh created timestamp"
    );
    assert_eq!(
        copied.created, copied.modified,
        "new document timestamps agree"
    );
    assert!(!copied.archived, "active destination");
    assert!(!copied.immutable, "editable destination");
    let pedigree = copied.pedigree.as_ref().expect("copy pedigree");
    assert_eq!(pedigree.schema, 1, "pedigree schema");
    assert_eq!(pedigree.relation, "clone", "pedigree relation");
    assert!(!pedigree.recorded_at.is_empty(), "pedigree timestamp");
    let parent = pedigree.parent.as_ref().expect("direct parent");
    assert_eq!(parent.document_id, source.id, "parent document");
    assert_eq!(parent.node, source_document.meta.node, "parent node");
    assert_eq!(parent.title, source_document.meta.title, "parent title");
    assert_eq!(
        parent.content_hash,
        crate::ledger::content_hash(source_document.body_html.as_bytes()),
        "parent hash"
    );
    assert_eq!(
        pedigree.root,
        source_document.meta.pedigree.as_ref().unwrap().root,
        "retained root"
    );

    let target_store = crate::store::DocumentStore::new(
        profile_dir(dir.path(), &target.fingerprint).join("documents"),
        target.fingerprint.clone(),
    )
    .unwrap();
    let copied_document = target_store.read(&copied.id).unwrap();
    assert_eq!(
        copied_document.body_html, source_document.body_html,
        "body, embedded media, and state"
    );
    assert_eq!(
        copied_document.source_html, None,
        "no received artifact on editable copy"
    );
    let package_entries: Vec<String> = crate::library_fs::read_dir(target_store.dir(&copied.id))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        package_entries.len(),
        2,
        "only the authored package files cross"
    );
    assert!(package_entries.contains(&"document.html".to_string()));
    assert!(package_entries.contains(&"meta.json".to_string()));
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &source_identity)),
        source_before,
        "source profile byte identity"
    );
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &bystander.fingerprint)),
        bystander_before,
        "bystander byte identity"
    );

    let replay = registry
        .copy_document(
            &source.id,
            &target.fingerprint,
            "123e4567-e89b-42d3-a456-426614174000",
            &expected,
            css,
        )
        .await
        .unwrap();
    assert_eq!(
        replay.disposition,
        CopyDisposition::Existing,
        "idempotent replay"
    );
    assert_eq!(replay.document.id, copied.id, "same destination");
    assert_eq!(
        target_store.list().unwrap().len(),
        1,
        "one destination package"
    );

    let conflicting_source = source_runtime
        .store
        .create("Different operation", "plain", css)
        .unwrap();
    let conflict_token = source_runtime
        .store
        .version_token(&conflicting_source.id)
        .unwrap();
    assert!(matches!(
        registry
            .copy_document(
                &conflicting_source.id,
                &target.fingerprint,
                "123e4567-e89b-42d3-a456-426614174000",
                &conflict_token,
                css,
            )
            .await,
        Err(CopyError::Identity(IdentitiesError::Conflict(_)))
    ));

    source_runtime
        .store
        .update(&source.id, Some("Changed after dialog"), None, css, None)
        .unwrap();
    assert!(matches!(
        registry
            .copy_document(
                &source.id,
                &target.fingerprint,
                "123e4567-e89b-42d3-a456-426614174001",
                &expected,
                css,
            )
            .await,
        Err(CopyError::Store(
            crate::store::StoreError::VersionMismatch { .. }
        ))
    ));
    for (fingerprint, operation) in [
        (
            source_identity.as_str(),
            "123e4567-e89b-42d3-a456-426614174002",
        ),
        (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "123e4567-e89b-42d3-a456-426614174003",
        ),
        (target.fingerprint.as_str(), "not-an-operation"),
    ] {
        assert!(
            registry
                .copy_document(
                    &source.id,
                    fingerprint,
                    operation,
                    &source_runtime.store.version_token(&source.id).unwrap(),
                    css
                )
                .await
                .is_err(),
            "refuse target/operation {fingerprint}/{operation}"
        );
    }

    let local = source_runtime
        .store
        .create("Local root", "plain", css)
        .unwrap();
    let local_document = source_runtime.store.read(&local.id).unwrap();
    let local_copy = registry
        .copy_document(
            &local.id,
            &bystander.fingerprint,
            "123e4567-e89b-42d3-a456-426614174004",
            &source_runtime.store.version_token(&local.id).unwrap(),
            css,
        )
        .await
        .unwrap();
    let local_pedigree = local_copy.document.pedigree.unwrap();
    assert_eq!(local_pedigree.root.node, local_document.meta.node);
    assert_eq!(local_pedigree.root.document_id, local.id);
    assert_eq!(local_pedigree.root.version, None);
    assert_eq!(
        local_pedigree.root.content_hash,
        crate::ledger::content_hash(local_document.body_html.as_bytes())
    );

    let locked_local = source_runtime
        .store
        .create("Locked template", "plain", css)
        .unwrap();
    source_runtime
        .store
        .update(
            &locked_local.id,
            None,
            Some(r#"<p data-papyrus-locked>Fixed clause</p><p>Editable</p>"#),
            css,
            None,
        )
        .unwrap();
    let locked_copy = registry
        .copy_document(
            &locked_local.id,
            &target.fingerprint,
            "123e4567-e89b-42d3-a456-426614174099",
            &source_runtime
                .store
                .version_token(&locked_local.id)
                .unwrap(),
            css,
        )
        .await
        .unwrap();
    assert_eq!(locked_copy.document.inherited_locks.len(), 1);
    let copied_locked_doc = target_store.read(&locked_copy.document.id).unwrap();
    assert!(matches!(
        target_store.update(
            &locked_copy.document.id,
            None,
            Some(
                &copied_locked_doc
                    .body_html
                    .replace("Fixed clause", "Tampered")
            ),
            css,
            None,
        ),
        Err(crate::store::StoreError::LockedContent(_))
    ));

    let author_dir = TempDir::new().unwrap();
    let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
    let canonical = "<!doctype html><html><head><title>Received exact</title></head><body data-papyrus-body><main>Signed bytes</main></body></html>";
    let entry = Ledger::new(author_dir.path().join("ledger.jsonl"))
        .record(
            &author,
            "remote-source",
            canonical.as_bytes(),
            "2026-09-05T10:00:00Z".into(),
        )
        .unwrap();
    let artifact = crate::ledger::proof::embed(canonical, &entry).unwrap();
    let received = source_runtime
        .store
        .import_received(artifact.as_bytes(), "plain", css)
        .unwrap();
    let received_source = source_runtime.store.read(&received.id).unwrap();
    let immutable_copy = registry
        .copy_document(
            &received.id,
            &target.fingerprint,
            "123e4567-e89b-42d3-a456-426614174005",
            &source_runtime.store.version_token(&received.id).unwrap(),
            css,
        )
        .await
        .unwrap();
    assert_eq!(immutable_copy.disposition, CopyDisposition::Created);
    assert!(immutable_copy.document.immutable);
    let copied_pedigree = immutable_copy.document.pedigree.as_ref().unwrap();
    let source_pedigree = received.pedigree.as_ref().unwrap();
    assert_eq!(copied_pedigree.schema, source_pedigree.schema);
    assert_eq!(copied_pedigree.relation, source_pedigree.relation);
    assert_eq!(copied_pedigree.parent, source_pedigree.parent);
    assert_eq!(copied_pedigree.root, source_pedigree.root);
    let copied_received = target_store.read(&immutable_copy.document.id).unwrap();
    assert_eq!(copied_received.source_html, Some(artifact));
    assert!(!copied_received.body_html.is_empty());
    assert!(!received_source.body_html.is_empty());
    let immutable_dedup = registry
        .copy_document(
            &received.id,
            &target.fingerprint,
            "123e4567-e89b-42d3-a456-426614174006",
            &source_runtime.store.version_token(&received.id).unwrap(),
            css,
        )
        .await
        .unwrap();
    assert_eq!(immutable_dedup.disposition, CopyDisposition::Existing);
    assert_eq!(immutable_dedup.document.id, immutable_copy.document.id);

    let bystander_count = crate::store::DocumentStore::new(
        profile_dir(dir.path(), &bystander.fingerprint).join("documents"),
        bystander.fingerprint.clone(),
    )
    .unwrap()
    .list()
    .unwrap()
    .len();
    crate::library_fs::write(
        source_runtime.store.dir(&received.id).join("received.html"),
        b"<html><body>unsigned replacement</body></html>",
    )
    .unwrap();
    assert!(registry
        .copy_document(
            &received.id,
            &bystander.fingerprint,
            "123e4567-e89b-42d3-a456-426614174007",
            &source_runtime.store.version_token(&received.id).unwrap(),
            css,
        )
        .await
        .is_err());
    assert_eq!(
        crate::store::DocumentStore::new(
            profile_dir(dir.path(), &bystander.fingerprint).join("documents"),
            bystander.fingerprint.clone(),
        )
        .unwrap()
        .list()
        .unwrap()
        .len(),
        bystander_count,
        "corrupt received bytes expose no target"
    );

    {
        let mut index = registry.index.lock().unwrap();
        index
            .profiles
            .iter_mut()
            .find(|profile| profile.fingerprint == target.fingerprint)
            .unwrap()
            .state = ProfileState::Retiring;
    }
    assert!(matches!(
        registry
            .copy_document(
                &local.id,
                &target.fingerprint,
                "123e4567-e89b-42d3-a456-426614174008",
                &source_runtime.store.version_token(&local.id).unwrap(),
                css,
            )
            .await,
        Err(CopyError::Identity(IdentitiesError::Conflict(_)))
    ));
    registry
        .index
        .lock()
        .unwrap()
        .profiles
        .iter_mut()
        .find(|profile| profile.fingerprint == target.fingerprint)
        .unwrap()
        .state = ProfileState::Established;

    let failed_target = registry.create("Unavailable storage").await.unwrap();
    let failed_profile = profile_dir(dir.path(), &failed_target.fingerprint);
    crate::library_fs::create_dir(failed_profile.join("copy-journal.json")).unwrap();
    let failed_store = crate::store::DocumentStore::new(
        failed_profile.join("documents"),
        failed_target.fingerprint.clone(),
    )
    .unwrap();
    assert!(registry
        .copy_document(
            &local.id,
            &failed_target.fingerprint,
            "123e4567-e89b-42d3-a456-426614174009",
            &source_runtime.store.version_token(&local.id).unwrap(),
            css,
        )
        .await
        .is_err());
    assert!(
        failed_store.list().unwrap().is_empty(),
        "journal failure exposes no target"
    );

    let abandoned = profile_dir(dir.path(), &target.fingerprint)
        .join(".copy-staging")
        .join("abandoned");
    crate::library_fs::create_dir_all(&abandoned).unwrap();
    crate::library_fs::write(abandoned.join("partial"), b"not a document").unwrap();
    drop(registry);
    let _restarted = start_registry(dir.path()).await;
    assert!(
        !profile_dir(dir.path(), &target.fingerprint)
            .join(".copy-staging")
            .exists(),
        "startup removes abandoned staging"
    );
}

/// A segmented publication written at the legacy root must move with the
/// document. Otherwise the profile has artifact 0 and an empty ledger, and
/// the next send tries to publish index 0 again.
#[tokio::test]
async fn ut_pap_068_adoption_moves_segmented_ledger_with_publication() {
    // CONFORMANCE: REQ-PAP-090 / UT-PAP-068
    // COUNTEREXAMPLE: adoption moves published/0.html into the profile and
    // leaves ledger.jsonl.d behind, so send fails because publication 0
    // already exists.
    let dir = TempDir::new().unwrap();
    let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).expect("key");
    let fingerprint = identity.fingerprint();
    let store = crate::store::DocumentStore::new(dir.path().join("documents"), fingerprint.clone())
        .unwrap();
    let meta = store.create("Adopted publication", "plain", "").unwrap();
    let ledger = Ledger::new(dir.path().join("ledger.jsonl"));
    let entry = ledger
        .record(
            &identity,
            &meta.id,
            b"adopted canonical bytes",
            "2026-09-22T00:00:00Z".into(),
        )
        .unwrap();
    store
        .write_published(&meta.id, entry.index, "signed artifact")
        .unwrap();
    assert!(dir.path().join("ledger.jsonl.d").is_dir());

    let registry = start_registry(dir.path()).await;
    let current = registry.current();
    assert_eq!(
        current
            .ledger
            .latest_for(&meta.id)
            .unwrap()
            .map(|found| found.index),
        Some(entry.index)
    );
    assert_eq!(
        current.store.read_published(&meta.id, entry.index).unwrap(),
        "signed artifact"
    );
    assert!(!dir.path().join("ledger.jsonl.d").exists());
    assert!(!dir.path().join("ledger.jsonl.selected").exists());
}

/// UT-PAP-068 (traces to DET-PAP-060): legacy adoption is byte-preserving
/// and leaves no identity-scoped bytes outside the profile root.
#[tokio::test]
async fn ut_pap_068_adoption_preserves_bytes_and_contains_roots() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: legacy adoption leaves durable search invalidations at
    // the device root instead of moving them with their document authority.
    let dir = TempDir::new().unwrap();
    let fingerprint = build_legacy_fixture(dir.path());
    let mut expected: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for item in LEGACY_ITEMS {
        let source = dir.path().join(item);
        if source.exists() {
            for (rel, bytes) in tree_snapshot(dir.path())
                .into_iter()
                .filter(|(rel, _)| rel == item || rel.starts_with(&format!("{item}/")))
            {
                expected.insert(rel, bytes);
            }
        }
    }

    let registry = start_registry(dir.path()).await;
    assert_eq!(registry.current().fingerprint, fingerprint);

    // Everything identity-scoped moved beneath the single profile root.
    let profile = profile_dir(dir.path(), &fingerprint);
    let moved = tree_snapshot(&profile);
    for (rel, bytes) in &expected {
        assert_eq!(
            moved.get(rel).map(Vec::as_slice),
            Some(bytes.as_slice()),
            "{rel} must be inside the profile root, byte-identical"
        );
    }
    for item in LEGACY_ITEMS {
        assert!(
            !dir.path().join(item).exists(),
            "{item} must not remain at the legacy root"
        );
    }
    // The data-directory root holds only device-local state. Adoption of a
    // legacy tree must not invent `.first-open-guide` — absent stays pending.
    // CONFORMANCE: REQ-PAP-235 / UT-PAP-068
    // COUNTEREXAMPLE: adoption writes the marker so a field install that
    // never saw the guide looks already decided.
    assert_eq!(
        root_entries(dir.path()),
        vec![
            ".papyrus.lock".to_string(),
            ".runtime-session.json".to_string(),
            "identities".to_string()
        ]
    );

    // Restart re-validates and stays stable.
    drop(registry);
    let registry = start_registry(dir.path()).await;
    assert_eq!(registry.current().fingerprint, fingerprint);
    let list = registry.list();
    assert_eq!(list.len(), 1);
    assert!(list[0].active);
    assert_eq!(list[0].fingerprint, fingerprint);
}

/// UT-PAP-068: a fresh install creates the first profile inside its root.
#[tokio::test]
async fn ut_pap_068_fresh_install_creates_first_profile() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let fingerprint = registry.current().fingerprint.clone();
    assert_eq!(fingerprint.len(), 64);
    assert!(profile_dir(dir.path(), &fingerprint)
        .join("node.key")
        .is_file());
    assert_eq!(
        root_entries(dir.path()),
        vec![
            super::first_open::MARKER_FILE.to_string(),
            // DD-189: a new installation records the version it started on.
            crate::whats_new::MARKER_FILE.to_string(),
            "identities".to_string()
        ]
    );
}

/// UT-PAP-068: duplicate names never identify a profile; every scoped
/// store — including the document store — belongs to the same profile as
/// the key, and switching swaps the whole context.
#[tokio::test]
async fn ut_pap_068_profiles_stay_isolated_across_selection() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();
    registry.rename(&first, "Work").unwrap();
    let second = registry.create("Work").await.unwrap().fingerprint;
    assert_ne!(first, second, "same name, distinct fingerprints");

    // Author a document under the first profile.
    let ctx = registry.current();
    assert_eq!(ctx.fingerprint, first, "creation does not switch");
    let meta = ctx.store.create("First's document", "", "").unwrap();
    assert_eq!(meta.node, first, "document is stamped with its author");

    // Switch: the visible document space and key change together.
    let ctx = registry.select(&second).await.unwrap();
    assert_eq!(ctx.fingerprint, second);
    assert_eq!(ctx.identity.fingerprint(), second);
    assert!(
        ctx.store.list().unwrap().is_empty(),
        "the second identity's document space starts empty"
    );
    assert!(ctx.profile_dir.ends_with(Path::new(&format!(
        "{IDENTITIES_DIR}/{PROFILES_DIR}/{second}"
    ))));

    // Switch back: the first identity's complete state returns.
    let ctx = registry.select(&first).await.unwrap();
    let docs = ctx.store.list().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].node, first, "authorship was not rewritten");

    // Name addressing is never valid — only complete fingerprints.
    assert!(matches!(
        registry.select("Work").await,
        Err(IdentitiesError::Invalid(_))
    ));
}

/// UT-PAP-068: selection atomically changes only the active index field.
#[tokio::test]
async fn ut_pap_068_selection_changes_only_the_active_field() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();
    let second = registry.create("Other").await.unwrap().fingerprint;

    let before: serde_json::Value =
        serde_json::from_slice(&crate::library_fs::read(index_path(dir.path())).unwrap()).unwrap();
    registry.select(&second).await.unwrap();
    let after: serde_json::Value =
        serde_json::from_slice(&crate::library_fs::read(index_path(dir.path())).unwrap()).unwrap();

    assert_eq!(before["active_fingerprint"], first.as_str());
    assert_eq!(after["active_fingerprint"], second.as_str());
    assert_eq!(
        before["profiles"], after["profiles"],
        "selection rewrites nothing but the active field"
    );
    assert_eq!(before["version"], after["version"]);

    // Selecting an unknown fingerprint changes nothing.
    let missing = "f".repeat(64);
    assert!(matches!(
        registry.select(&missing).await,
        Err(IdentitiesError::NotFound(_))
    ));
    let unchanged: serde_json::Value =
        serde_json::from_slice(&crate::library_fs::read(index_path(dir.path())).unwrap()).unwrap();
    assert_eq!(unchanged, after);
}

/// UT-PAP-068: an identity-sensitive operation blocks selection and
/// retirement until it settles.
#[tokio::test]
async fn ut_pap_068_sensitive_operations_block_profile_mutations() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();
    let second = registry.create("B").await.unwrap().fingerprint;

    let sensitive = registry.sensitive().await;
    assert_eq!(sensitive.fingerprint, first);
    assert!(matches!(
        registry.select(&second).await,
        Err(IdentitiesError::Busy(_))
    ));
    assert!(matches!(
        registry
            .retire(
                &second,
                RETIRE_CONFIRMATION,
                RetireEvidence::LoseContinuity {
                    acknowledgement: CONTINUITY_LOSS.into()
                }
            )
            .await,
        Err(IdentitiesError::Busy(_))
    ));
    assert!(matches!(
        registry.create("C").await,
        Err(IdentitiesError::Busy(_))
    ));
    drop(sensitive);
    registry.select(&second).await.unwrap();
    assert_eq!(registry.current().fingerprint, second);
}

/// UT-PAP-688 (issue #1050): selection waits for a brief document-owner
/// lookup instead of being refused, and still refuses during a sensitive
/// operation.
// TEST-EVIDENCE: UT-PAP-688
#[tokio::test]
async fn ut_pap_688_selection_waits_for_lookups_but_not_sensitive_operations() {
    // CONFORMANCE: REQ-PAP-090 / UT-PAP-688
    // COUNTEREXAMPLE: switching identity while the Library resolves its cards
    // is refused with identity_busy although no sensitive operation runs.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();
    let second = registry.create("B").await.unwrap().fingerprint;

    let lookup = registry.resolution.clone().read_owned().await;
    let mut selecting = Box::pin(registry.select(&second));
    assert!(
        futures::poll!(selecting.as_mut()).is_pending(),
        "waits for the lookup"
    );
    assert_eq!(registry.current().fingerprint, first);
    drop(lookup);
    selecting.await.expect("selected once the lookup ends");
    assert_eq!(registry.current().fingerprint, second);

    let sensitive = registry.sensitive().await;
    assert!(
        matches!(registry.select(&first).await, Err(IdentitiesError::Busy(_))),
        "a sensitive operation still refuses at once"
    );
    drop(sensitive);

    let mutation = registry.waiting_mutation_guard().await.unwrap();
    let mut resolving = Box::pin(registry.document_owner("no-such-document"));
    assert!(
        futures::poll!(resolving.as_mut()).is_pending(),
        "a lookup waits for a running mutation"
    );
    drop(mutation);
    assert!(matches!(resolving.await, Err(IdentitiesError::NotFound(_))));
}

/// UT-PAP-068: rename is fingerprint-addressed and bounded.
#[tokio::test]
async fn ut_pap_068_rename_is_bounded_and_fingerprint_addressed() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();

    registry.rename(&first, "  Personal  ").unwrap();
    assert_eq!(registry.list()[0].display_name, "Personal");

    assert!(matches!(
        registry.rename(&first, &"x".repeat(MAX_NAME_CHARS + 1)),
        Err(IdentitiesError::Invalid(_))
    ));
    assert!(matches!(
        registry.rename(&first, "bad\u{0007}name"),
        Err(IdentitiesError::Invalid(_))
    ));
    assert!(matches!(
        registry.rename(&"a".repeat(64), "Ghost"),
        Err(IdentitiesError::NotFound(_))
    ));
    assert!(
        matches!(
            registry.rename("Personal", "Ghost"),
            Err(IdentitiesError::Invalid(_)),
        ),
        "names never address a profile"
    );
    assert_eq!(registry.list()[0].display_name, "Personal");
}

/// UT-PAP-068: backup, verification, and exact restore preserve every
/// non-target profile and never duplicate a fingerprint.
#[tokio::test]
async fn ut_pap_068_backup_verify_restore_roundtrip() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();
    let second = registry.create("B").await.unwrap().fingerprint;

    let backup = registry.backup(&second).unwrap();
    assert_eq!(backup.export.fingerprint, second);
    assert_eq!(backup.digest, sha256_hex(backup.export.backup.as_bytes()));
    assert!(
        !backup.export.backup.contains(&first),
        "a backup names only its own identity"
    );

    // Verification proves decryptability; the wrong code fails closed.
    let digest = registry
        .verify_backup(
            &second,
            backup.export.backup.as_bytes(),
            &backup.export.recovery_code,
        )
        .unwrap();
    assert_eq!(digest, backup.digest);
    assert!(registry
        .verify_backup(
            &second,
            backup.export.backup.as_bytes(),
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
        )
        .is_err());
    assert!(
        matches!(
            registry.verify_backup(
                &first,
                backup.export.backup.as_bytes(),
                &backup.export.recovery_code
            ),
            Err(IdentitiesError::Conflict(_))
        ),
        "a backup for one fingerprint cannot verify another"
    );

    // Restoring an already-present fingerprint is refused; nothing changes.
    let before = tree_snapshot(&profiles_dir(dir.path()));
    assert!(matches!(
        registry
            .restore(
                backup.export.backup.as_bytes(),
                &backup.export.recovery_code,
                "Copy"
            )
            .await,
        Err(IdentitiesError::Conflict(_))
    ));
    assert_eq!(before, tree_snapshot(&profiles_dir(dir.path())));

    // Restore into another installation that already holds a profile.
    let other = TempDir::new().unwrap();
    let other_registry = start_registry(other.path()).await;
    let resident = other_registry.current().fingerprint.clone();
    let resident_before = tree_snapshot(&profile_dir(other.path(), &resident));
    let restored = other_registry
        .restore(
            backup.export.backup.as_bytes(),
            &backup.export.recovery_code,
            "Restored",
        )
        .await
        .unwrap();
    assert_eq!(restored.fingerprint, second, "exact fingerprint restored");
    assert_eq!(
        other_registry.current().fingerprint,
        resident,
        "restore never selects implicitly"
    );
    assert_eq!(
        resident_before,
        tree_snapshot(&profile_dir(other.path(), &resident)),
        "the resident profile is byte-identical after restore"
    );
}

/// UT-PAP-068: retirement demands exact confirmations plus verified
/// recoverability or explicit continuity loss, refuses the active and the
/// final profile, and never touches a non-target profile.
#[tokio::test]
async fn ut_pap_068_retirement_gates_and_preserves_non_targets() {
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();

    // The final remaining identity cannot be retired.
    assert!(matches!(
        registry
            .retire(
                &first,
                RETIRE_CONFIRMATION,
                RetireEvidence::LoseContinuity {
                    acknowledgement: CONTINUITY_LOSS.into()
                }
            )
            .await,
        Err(IdentitiesError::Conflict(_))
    ));

    let second = registry.create("B").await.unwrap().fingerprint;

    // The active profile is never retired (no implicit successor).
    assert!(matches!(
        registry
            .retire(
                &first,
                RETIRE_CONFIRMATION,
                RetireEvidence::LoseContinuity {
                    acknowledgement: CONTINUITY_LOSS.into()
                }
            )
            .await,
        Err(IdentitiesError::Conflict(_))
    ));

    // Wrong confirmations change nothing.
    for wrong in ["understood", "", " UNDERSTOOD"] {
        assert!(matches!(
            registry
                .retire(
                    &second,
                    wrong,
                    RetireEvidence::LoseContinuity {
                        acknowledgement: CONTINUITY_LOSS.into()
                    }
                )
                .await,
            Err(IdentitiesError::Confirmation(_))
        ));
    }
    assert!(matches!(
        registry
            .retire(
                &second,
                RETIRE_CONFIRMATION,
                RetireEvidence::LoseContinuity {
                    acknowledgement: "lose continuity".into()
                }
            )
            .await,
        Err(IdentitiesError::Confirmation(_))
    ));
    // A stale or unverified backup digest is not recoverability evidence.
    assert!(matches!(
        registry
            .retire(
                &second,
                RETIRE_CONFIRMATION,
                RetireEvidence::VerifiedBackup {
                    digest: "0".repeat(64)
                }
            )
            .await,
        Err(IdentitiesError::Confirmation(_))
    ));
    assert_eq!(registry.list().len(), 2, "nothing was retired yet");

    // Verified-backup path: export, verify, retire.
    let backup = registry.backup(&second).unwrap();
    let digest = registry
        .verify_backup(
            &second,
            backup.export.backup.as_bytes(),
            &backup.export.recovery_code,
        )
        .unwrap();
    let first_before = tree_snapshot(&profile_dir(dir.path(), &first));
    registry
        .retire(
            &second,
            RETIRE_CONFIRMATION,
            RetireEvidence::VerifiedBackup { digest },
        )
        .await
        .unwrap();
    assert_eq!(registry.list().len(), 1);
    assert!(!profile_dir(dir.path(), &second).exists());
    assert_eq!(
        first_before,
        tree_snapshot(&profile_dir(dir.path(), &first)),
        "the non-target profile is byte-identical"
    );
    assert_eq!(registry.current().fingerprint, first, "no successor chosen");

    // Continuity-loss path for a third profile.
    let third = registry.create("C").await.unwrap().fingerprint;
    registry
        .retire(
            &third,
            RETIRE_CONFIRMATION,
            RetireEvidence::LoseContinuity {
                acknowledgement: CONTINUITY_LOSS.into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(registry.list().len(), 1);
}

/// UT-PAP-068: corrupt durable state fails closed at load and identifies
/// the problem instead of guessing.
#[tokio::test]
async fn ut_pap_068_corrupt_state_fails_closed() {
    // Index ↔ directory disagreement: directory without an entry.
    let dir = TempDir::new().unwrap();
    {
        let registry = start_registry(dir.path()).await;
        registry.create("B").await.unwrap();
    }
    crate::library_fs::create_dir_all(profiles_dir(dir.path()).join("a".repeat(64))).unwrap();
    assert!(matches!(
        IdentityRegistry::start(dir.path(), Transport::Disabled).await,
        Err(IdentitiesError::Corrupt(_))
    ));

    // Unreadable index.
    let dir = TempDir::new().unwrap();
    {
        start_registry(dir.path()).await;
    }
    crate::library_fs::write(index_path(dir.path()), b"not json").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        crate::library_fs::set_permissions(
            index_path(dir.path()),
            crate::library_fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    assert!(matches!(
        IdentityRegistry::start(dir.path(), Transport::Disabled).await,
        Err(IdentitiesError::Corrupt(_))
    ));

    // Active fingerprint absent from the profile list.
    let dir = TempDir::new().unwrap();
    let fingerprint = {
        let registry = start_registry(dir.path()).await;
        registry.current().fingerprint.clone()
    };
    let raw = crate::library_fs::read_to_string(index_path(dir.path())).unwrap();
    let ghost = "b".repeat(64);
    atomic_write_owner_only(
        &index_path(dir.path()),
        raw.replace(
            &format!("\"active_fingerprint\": \"{fingerprint}\""),
            &format!("\"active_fingerprint\": \"{ghost}\""),
        )
        .as_bytes(),
    )
    .unwrap();
    assert!(matches!(
        IdentityRegistry::start(dir.path(), Transport::Disabled).await,
        Err(IdentitiesError::Corrupt(_))
    ));

    // Key ↔ directory mismatch: a profile directory renamed to another
    // valid-looking fingerprint fails the key check.
    let dir = TempDir::new().unwrap();
    let fingerprint = {
        let registry = start_registry(dir.path()).await;
        registry.current().fingerprint.clone()
    };
    let forged = "c".repeat(64);
    crate::library_fs::rename(
        profile_dir(dir.path(), &fingerprint),
        profile_dir(dir.path(), &forged),
    )
    .unwrap();
    let raw = crate::library_fs::read_to_string(index_path(dir.path())).unwrap();
    atomic_write_owner_only(
        &index_path(dir.path()),
        raw.replace(&fingerprint, &forged).as_bytes(),
    )
    .unwrap();
    assert!(matches!(
        IdentityRegistry::start(dir.path(), Transport::Disabled).await,
        Err(IdentitiesError::Corrupt(_))
    ));

    // Legacy identity-scoped bytes outside every profile root are mixed
    // state, not something to adopt silently next to an existing index.
    let dir = TempDir::new().unwrap();
    {
        start_registry(dir.path()).await;
    }
    crate::library_fs::write(dir.path().join("ledger.jsonl"), b"stray").unwrap();
    assert!(matches!(
        IdentityRegistry::start(dir.path(), Transport::Disabled).await,
        Err(IdentitiesError::Corrupt(_))
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // World-readable index is rejected.
        let dir = TempDir::new().unwrap();
        {
            start_registry(dir.path()).await;
        }
        crate::library_fs::set_permissions(
            index_path(dir.path()),
            crate::library_fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(matches!(
            IdentityRegistry::start(dir.path(), Transport::Disabled).await,
            Err(IdentitiesError::Corrupt(_))
        ));

        // Unsafe private-key permissions fail closed.
        let dir = TempDir::new().unwrap();
        let fingerprint = {
            let registry = start_registry(dir.path()).await;
            registry.current().fingerprint.clone()
        };
        crate::library_fs::set_permissions(
            profile_dir(dir.path(), &fingerprint).join("node.key"),
            crate::library_fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(IdentityRegistry::start(dir.path(), Transport::Disabled)
            .await
            .is_err());
    }
}

/// UT-PAP-068: interrupted adoption and retirement resume to a consistent
/// collection without inventing or losing state.
#[tokio::test]
async fn ut_pap_068_interrupted_adoption_and_retirement_resume() {
    // Adoption interrupted after the journal but before any move.
    let dir = TempDir::new().unwrap();
    let fingerprint = build_legacy_fixture(dir.path());
    let journal = AdoptionJournal {
        version: 1,
        fingerprint: fingerprint.clone(),
    };
    atomic_write_owner_only(
        &journal_path(dir.path()),
        &serde_json::to_vec_pretty(&journal).unwrap(),
    )
    .unwrap();
    let ledger_bytes = crate::library_fs::read(dir.path().join("ledger.jsonl")).unwrap();
    let registry = start_registry(dir.path()).await;
    assert_eq!(registry.current().fingerprint, fingerprint);
    assert!(!journal_path(dir.path()).exists());
    assert_eq!(
        crate::library_fs::read(profile_dir(dir.path(), &fingerprint).join("ledger.jsonl"))
            .unwrap(),
        ledger_bytes
    );
    drop(registry);

    // Adoption interrupted midway: some items already moved.
    let dir = TempDir::new().unwrap();
    let fingerprint = build_legacy_fixture(dir.path());
    atomic_write_owner_only(
        &journal_path(dir.path()),
        &serde_json::to_vec_pretty(&AdoptionJournal {
            version: 1,
            fingerprint: fingerprint.clone(),
        })
        .unwrap(),
    )
    .unwrap();
    let destination = profile_dir(dir.path(), &fingerprint);
    crate::library_fs::create_dir_all(&destination).unwrap();
    crate::library_fs::rename(
        dir.path().join("ledger.jsonl"),
        destination.join("ledger.jsonl"),
    )
    .unwrap();
    let registry = start_registry(dir.path()).await;
    assert_eq!(registry.current().fingerprint, fingerprint);
    assert!(destination.join("documents").join("d1").is_dir());
    drop(registry);

    // Retirement already durably decided resumes to completion.
    let dir = TempDir::new().unwrap();
    let (first, second) = {
        let registry = start_registry(dir.path()).await;
        let first = registry.current().fingerprint.clone();
        let second = registry.create("B").await.unwrap().fingerprint;
        (first, second)
    };
    let raw = crate::library_fs::read_to_string(index_path(dir.path())).unwrap();
    atomic_write_owner_only(
            &index_path(dir.path()),
            raw.replace(
                &format!("\"fingerprint\": \"{second}\",\n      \"display_name\": \"B\",\n      \"state\": \"established\""),
                &format!("\"fingerprint\": \"{second}\",\n      \"display_name\": \"B\",\n      \"state\": \"retiring\""),
            )
            .as_bytes(),
        )
        .unwrap();
    let registry = start_registry(dir.path()).await;
    assert_eq!(registry.current().fingerprint, first);
    assert_eq!(registry.list().len(), 1);
    assert!(!profile_dir(dir.path(), &second).exists());
}

/// Build one signed, peer-introduced artifact from a sender node's own
/// ledger, exactly as the delivery path produces it.
fn signed_artifact(
    sender_dir: &Path,
    sender_id: &NodeIdentity,
    sender_node: &P2pNode,
    document_id: &str,
    title: &str,
) -> String {
    let canonical = format!(
        "<!doctype html><html><head><title>{title}</title></head>\
             <body data-papyrus-body><h1>{title}</h1></body></html>"
    );
    let entry = Ledger::new(sender_dir.join("ledger.jsonl"))
        .record_with_peer(
            sender_id,
            document_id,
            canonical.as_bytes(),
            "2026-07-24T10:00:00Z".into(),
            Some(sender_node.introduction()),
        )
        .expect("sender ledger entry");
    crate::ledger::proof::embed(&canonical, &entry).expect("embedded artifact")
}

fn inbox_names(data_dir: &Path, fingerprint: &str) -> Vec<String> {
    let inbox = profile_dir(data_dir, fingerprint).join("inbox");
    if !inbox.is_dir() {
        return Vec::new();
    }
    let mut names: Vec<String> = crate::library_fs::read_dir(&inbox)
        .expect("inbox listing")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n != "index.json" && n != ".DS_Store")
        .collect();
    names.sort();
    names
}

/// UT-PAP-137 (traces to DET-PAP-113): the supervisor's bound set is
/// exactly the active profile plus each opted-in live profile — absent
/// flag means off — reconciled on switch and toggle rather than rebuilt;
/// an opted-in non-active delivery lands only in its owner's inbox and
/// regenerates the opaque arrival token; a refused or failed toggle
/// changes nothing; retirement always unbinds; and one profile's bind
/// failure never disturbs the others or the active editor.
#[tokio::test]
async fn ut_pap_137_supervisor_binds_active_plus_opted_in() {
    let dir = TempDir::new().unwrap();
    let registry = IdentityRegistry::start(dir.path(), Transport::LocalOnly)
        .await
        .expect("registry starts");
    let a = registry.current().fingerprint.clone();
    let b = registry.create("B").await.unwrap().fingerprint;
    let c = registry.create("C").await.unwrap().fingerprint;

    // New profiles default off; only the active profile is bound.
    assert!(registry
        .list()
        .iter()
        .all(|p| !p.background_reception && p.bind_error.is_none()));
    assert_eq!(registry.bound_fingerprints(), vec![a.clone()]);

    // Toggling B on binds exactly B's endpoint, keyed by B's fingerprint.
    registry.set_background_reception(&b, true).await.unwrap();
    let mut expected = vec![a.clone(), b.clone()];
    expected.sort();
    assert_eq!(registry.bound_fingerprints(), expected);
    let b_node = registry.bound_endpoint(&b).expect("B bound");
    assert_eq!(b_node.endpoint_id(), b, "endpoint id equals fingerprint");

    // Selecting B reconciles: B's endpoint is the same instance (never
    // rebound), A — off and no longer active — unbinds, C stays unbound.
    registry.select(&b).await.unwrap();
    let b_after = registry.bound_endpoint(&b).expect("B still bound");
    assert!(
        Arc::ptr_eq(&b_node, &b_after),
        "a switch must reuse the bound endpoint, not rebind it"
    );
    assert_eq!(registry.bound_fingerprints(), vec![b.clone()]);

    // Selecting C binds C (active) while opted-in B stays bound.
    registry.select(&c).await.unwrap();
    let mut expected = vec![b.clone(), c.clone()];
    expected.sort();
    assert_eq!(registry.bound_fingerprints(), expected);

    // A delivery to opted-in, non-active B lands only in B's own inbox
    // and regenerates the opaque arrival token.
    let sender_dir = TempDir::new().unwrap();
    let sender_id = NodeIdentity::load_or_generate(&sender_dir.path().join("node.key")).unwrap();
    let sender = P2pNode::bind_local(&sender_id, sender_dir.path())
        .await
        .unwrap();
    let for_b = signed_artifact(sender_dir.path(), &sender_id, &sender, "doc-b", "For B");
    // REQ-PAP-144: each receiving profile consents for itself. Consent is
    // per profile, so B's grant says nothing about A's or C's.
    for (fingerprint, node) in [(&b, &b_after)] {
        let invitation = node
            .consent()
            .issue_invitation(
                &NodeIdentity::load_established(
                    &profile_dir(dir.path(), fingerprint).join("node.key"),
                )
                .unwrap(),
                &node.endpoint_id(),
                7,
                "",
                &[],
            )
            .unwrap();
        sender
            .redeem_invitation_to_addr(node.endpoint_addr(), &invitation, false)
            .await
            .unwrap();
    }
    let token_before = registry.arrival_token();
    sender
        .send_to_addr(b_after.endpoint_addr(), for_b.as_bytes())
        .await
        .expect("delivery to opted-in B completes without a switch");
    let token_after = registry.arrival_token();
    assert_ne!(
        token_before, token_after,
        "a cross-identity arrival regenerates the token"
    );
    assert_eq!(token_after.len(), 32, "opaque token, nothing else");
    assert!(token_after.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(inbox_names(dir.path(), &b).len(), 1);
    assert!(inbox_names(dir.path(), &a).is_empty());
    assert!(inbox_names(dir.path(), &c).is_empty());

    // DET-PAP-115: a REFUSED delivery raises no arrival signal. The gate
    // computes the result before the arrival hook and the hook fires only
    // on success, so a blocked sender cannot raise an acknowledgement in
    // the active identity — it must receive nothing *and* signal nothing.
    // This matters most for B, which is reachable in the background while
    // the user is working as C.
    let b_store = b_after.store();
    b_store
        .block(&sender_id.fingerprint(), "Blocked sender")
        .expect("block the sender on B");
    let blocked_doc = signed_artifact(
        sender_dir.path(),
        &sender_id,
        &sender,
        "doc-blocked",
        "Blocked",
    );
    let token_before_blocked = registry.arrival_token();
    sender
        .send_to_addr(b_after.endpoint_addr(), blocked_doc.as_bytes())
        .await
        .expect_err("a blocked sender's delivery is refused");
    assert_eq!(
        registry.arrival_token(),
        token_before_blocked,
        "a blocked delivery must not regenerate the arrival token"
    );
    assert_eq!(
        inbox_names(dir.path(), &b).len(),
        1,
        "a blocked delivery stores nothing"
    );

    // A delivery to the active profile is not a cross-identity event.
    let for_c = signed_artifact(sender_dir.path(), &sender_id, &sender, "doc-c", "For C");
    let token_before = registry.arrival_token();
    let c_node = registry.bound_endpoint(&c).expect("active C bound");
    let c_invitation = c_node
        .consent()
        .issue_invitation(
            &NodeIdentity::load_established(&profile_dir(dir.path(), &c).join("node.key")).unwrap(),
            &c_node.endpoint_id(),
            7,
            "",
            &[],
        )
        .unwrap();
    sender
        .redeem_invitation_to_addr(c_node.endpoint_addr(), &c_invitation, false)
        .await
        .unwrap();
    sender
        .send_to_addr(c_node.endpoint_addr(), for_c.as_bytes())
        .await
        .expect("delivery to the active profile");
    assert_eq!(
        registry.arrival_token(),
        token_before,
        "an active-profile arrival must not touch the token"
    );
    assert_eq!(inbox_names(dir.path(), &c).len(), 1);

    // Toggling B off while non-active unbinds exactly B, promptly.
    registry.set_background_reception(&b, false).await.unwrap();
    assert_eq!(registry.bound_fingerprints(), vec![c.clone()]);

    // A toggle while the gate is held is refused as busy; neither the
    // stored preference nor the endpoint set changes.
    let sensitive = registry.sensitive().await;
    let refused = registry.set_background_reception(&b, true).await;
    assert!(matches!(refused, Err(IdentitiesError::Busy(_))));
    drop(sensitive);
    assert_eq!(registry.bound_fingerprints(), vec![c.clone()]);
    assert!(
        !registry
            .list()
            .iter()
            .find(|p| p.fingerprint == b)
            .unwrap()
            .background_reception
    );

    // The preference persists: a restart rebuilds active-plus-opted-in.
    registry.set_background_reception(&b, true).await.unwrap();
    drop(registry);
    let registry = IdentityRegistry::start(dir.path(), Transport::LocalOnly)
        .await
        .expect("registry restarts");
    assert_eq!(registry.current().fingerprint, c);
    let mut expected = vec![b.clone(), c.clone()];
    expected.sort();
    assert_eq!(registry.bound_fingerprints(), expected);

    // An index written before either reachability preference existed
    // carries neither field at all: absent means off for both, with no
    // migration — only the active profile binds, and no pre-existing
    // identity silently starts accepting requests from strangers
    // (REQ-PAP-146).
    drop(registry);
    let raw = crate::library_fs::read_to_string(index_path(dir.path())).unwrap();
    let stripped: String = raw
        .lines()
        .filter(|line| !line.contains("background_reception") && !line.contains("accept_requests"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("\"state\": \"established\",", "\"state\": \"established\"");
    atomic_write_owner_only(&index_path(dir.path()), stripped.as_bytes()).unwrap();
    let registry = IdentityRegistry::start(dir.path(), Transport::LocalOnly)
        .await
        .expect("a pre-preference index loads unchanged");
    assert!(registry.list().iter().all(|p| !p.background_reception));
    assert!(
        registry.list().iter().all(|p| !p.accept_requests),
        "absent means the door is shut"
    );
    assert_eq!(registry.bound_fingerprints(), vec![c.clone()]);
    drop(registry);
    // Restore the opted-in state for the remaining legs.
    let registry = IdentityRegistry::start(dir.path(), Transport::LocalOnly)
        .await
        .expect("registry restarts again");
    registry.set_background_reception(&b, true).await.unwrap();
    let mut expected = vec![b.clone(), c.clone()];
    expected.sort();
    assert_eq!(registry.bound_fingerprints(), expected);

    // Bind failure is isolated per profile: with A's key made unloadable
    // after startup, enabling A's reception fails, reports, records, and
    // restores the stored preference — every bound profile keeps serving.
    crate::library_fs::write(
        profile_dir(dir.path(), &a).join("node.key"),
        b"not a key at all",
    )
    .unwrap();
    let failed = registry.set_background_reception(&a, true).await;
    assert!(failed.is_err(), "an unbindable profile cannot opt in");
    let a_view = registry
        .list()
        .into_iter()
        .find(|p| p.fingerprint == a)
        .unwrap();
    assert!(!a_view.background_reception, "failed toggle restored off");
    assert!(a_view.bind_error.is_some(), "failure recorded per profile");
    assert_eq!(registry.bound_fingerprints(), expected);
    assert_eq!(registry.current().fingerprint, c, "active editor serves on");

    // Retirement always unbinds, opted in or not.
    registry
        .retire(
            &b,
            RETIRE_CONFIRMATION,
            RetireEvidence::LoseContinuity {
                acknowledgement: CONTINUITY_LOSS.into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(registry.bound_fingerprints(), vec![c.clone()]);
    assert!(registry.bound_endpoint(&b).is_none());
}
/// UT-PAP-201 (traces to DET-PAP-158, DD-124): deleting an identity is one
/// act, gated by the confirmation token, refused for the identity in use
/// and the last remaining one, and it destroys exactly one profile.
// Needs the protected library's change tracking, which the first Windows
// release defers (REQ-PAP-413, issue #1164).
#[cfg(not(windows))]
#[tokio::test]
async fn ut_pap_201_deleting_an_identity_is_gated_bounded_and_exact() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: an admitted thumbnail writer prevents target removal,
    // recreates its root, or a failed deletion leaves a live owner closed.
    let dir = TempDir::new().unwrap();
    let registry = IdentityRegistry::start(dir.path(), Transport::Disabled)
        .await
        .unwrap();
    let active = registry.list()[0].fingerprint.clone();
    let doomed = registry.create("Old work").await.unwrap().fingerprint;
    let bystander = registry.create("Bystander").await.unwrap().fingerprint;

    // The token gates it: every other value is refused and destroys nothing.
    for wrong in ["", "delete", "Delete", " DELETE", "DELETE ", "UNDERSTOOD"] {
        assert!(
            matches!(
                registry.delete_identity(&doomed, wrong).await,
                Err(IdentitiesError::Confirmation(_))
            ),
            "{wrong:?} must not delete"
        );
        assert!(profile_dir(dir.path(), &doomed).is_dir());
    }

    // The identity in use cannot be destroyed under itself, and the
    // collection cannot be emptied.
    assert!(matches!(
        registry.delete_identity(&active, "DELETE").await,
        Err(IdentitiesError::Conflict(_))
    ));
    assert!(profile_dir(dir.path(), &active).is_dir());

    let runtime = registry.document_runtimes.lock().await[&doomed].clone();
    let doc = runtime
        .store
        .create("Removal regression", "plain", "")
        .unwrap();
    // Disposable cache baseline follows actual search drain; authoritative
    // content is captured independently by the exact regression below.
    runtime.document_search.schedule_rebuild();
    let mut search_quiescence = runtime.document_search.close();
    search_quiescence.keep_closed();
    search_quiescence.drain().await.unwrap();
    fn cache_snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn visit(base: &Path, at: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            if let Ok(entries) = std::fs::read_dir(at) {
                for entry in entries {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        visit(base, &path, out);
                    } else {
                        out.insert(
                            path.strip_prefix(base).unwrap().to_path_buf(),
                            std::fs::read(&path).unwrap(),
                        );
                    }
                }
            }
        }
        let mut out = BTreeMap::new();
        visit(root, root, &mut out);
        out
    }
    let cache_root = profile_dir(dir.path(), &doomed).join("derived");
    let before_cache = cache_snapshot(&cache_root);
    let before = tree_snapshot(&profile_dir(dir.path(), &doomed));
    struct RefuseRemoval;
    impl crate::library_fs::ReadAuthority for RefuseRemoval {
        fn ensure_write(&self) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        fn exists(&self, _: &Path) -> io::Result<bool> {
            Ok(true)
        }
        fn read(&self, _: &Path, bytes: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
            bytes
        }
    }
    let journal = crate::library_fs::Journal::open(
        &profile_dir(dir.path(), &doomed),
        &dir.path().join("removal-support"),
    )
    .unwrap();
    journal
        .set_authority(Some(Arc::new(RefuseRemoval)))
        .unwrap();
    assert!(
        matches!(registry.delete_identity(&doomed, "DELETE").await, Err(IdentitiesError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &doomed)), before);
    assert_eq!(cache_snapshot(&cache_root), before_cache);
    assert!(registry
        .list()
        .iter()
        .any(|profile| profile.fingerprint == doomed));
    journal.set_authority(None).unwrap();
    assert_eq!(
        runtime.library_thumbnails.retry(&doc.id).unwrap()["state"],
        "pending",
        "failed live removal resumes preview admission"
    );
    registry.delete_identity(&doomed, "DELETE").await.unwrap();
    runtime.library_thumbnails.start().await;
    assert!(runtime.library_thumbnails.retry(&doc.id).is_err());
    assert_eq!(
        runtime.library_thumbnails.metadata(&doc),
        serde_json::json!({"state":"missing","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    assert!(
        !profile_dir(dir.path(), &doomed).exists(),
        "the whole root goes"
    );
    assert!(!registry.list().iter().any(|p| p.fingerprint == doomed));
    assert!(profile_dir(dir.path(), &active).is_dir(), "untouched");
    assert!(profile_dir(dir.path(), &bystander).is_dir(), "untouched");

    // Deleting the same identity twice is refused rather than reported as a
    // second success, and the deletion survives a reload of the index.
    assert!(matches!(
        registry.delete_identity(&doomed, "DELETE").await,
        Err(IdentitiesError::NotFound(_))
    ));
    let reopened = IdentityRegistry::start(dir.path(), Transport::Disabled)
        .await
        .unwrap();
    assert_eq!(reopened.list().len(), 2);

    // The last remaining identity is refused, so the collection can never
    // be emptied — asserted after deleting down to one.
    reopened
        .delete_identity(&bystander, "DELETE")
        .await
        .unwrap();
    assert_eq!(reopened.list().len(), 1);
    assert!(matches!(
        reopened.delete_identity(&active, "DELETE").await,
        Err(IdentitiesError::Conflict(_))
    ));
    assert!(profile_dir(dir.path(), &active).is_dir());
}

/// UT-PAP-201: identity surgery waits for an actual owned search write.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_exact_delete_waits_for_real_search_writer() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: deletion changes the target root/index while an admitted
    // real search write is held, or retained work recreates a deleted owner.
    struct Held {
        first: std::sync::atomic::AtomicBool,
        release: Mutex<bool>,
        wake: std::sync::Condvar,
        entered: tokio::sync::Notify,
    }
    impl Held {
        fn release(&self) {
            *self.release.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }
    struct Release(Arc<Held>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let dir = TempDir::new().unwrap();
    let registry = Arc::new(
        IdentityRegistry::start(dir.path(), Transport::Disabled)
            .await
            .unwrap(),
    );
    let active = registry.current().fingerprint.clone();
    let doomed = registry
        .create("Held search target")
        .await
        .unwrap()
        .fingerprint;
    let bystander = registry
        .create("Held search sibling")
        .await
        .unwrap()
        .fingerprint;
    let runtime = registry.document_runtimes.lock().await[&doomed].clone();
    // Issue #2429: close and drain doomed's document_search before authoring meta so
    // a pending search change survives until baseline.resume_live(), guaranteeing
    // schedule_rebuild() enters a real writer even if startup indexing already finished.
    runtime.library_thumbnails.stop().await;
    let mut baseline = runtime.document_search.close();
    baseline.keep_closed();
    baseline.drain().await.unwrap();
    let meta = runtime
        .store
        .create("Owned exact source", "plain", "")
        .unwrap();
    runtime
        .store
        .update(
            &meta.id,
            None,
            Some("<h1>Source survives owned background work</h1>"),
            "",
            None,
        )
        .unwrap();
    let active_before = tree_snapshot(&profile_dir(dir.path(), &active));
    let sibling_before = tree_snapshot(&profile_dir(dir.path(), &bystander));
    let target_before = tree_snapshot(&profile_dir(dir.path(), &doomed));
    let history_before =
        serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap();
    let chat_before = runtime.store.read_chat(&meta.id).unwrap();
    let index_before = registry
        .list()
        .into_iter()
        .map(|p| p.fingerprint)
        .collect::<Vec<_>>();
    let held = Arc::new(Held {
        first: std::sync::atomic::AtomicBool::new(false),
        release: Mutex::new(false),
        wake: std::sync::Condvar::new(),
        entered: tokio::sync::Notify::new(),
    });
    let _release = Release(held.clone());
    let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let writer = held.clone();
    runtime
        .document_search
        .test_observe_work(Arc::new(move |phase| {
            events.send(phase.to_owned()).ok();
            if matches!(phase, "rebuild" | "catalogue" | "incremental")
                && !writer.first.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                writer.entered.notify_one();
                let mut release = writer.release.lock().unwrap();
                while !*release {
                    release = writer.wake.wait(release).unwrap();
                }
            }
        }));
    baseline.resume_live();
    tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
        .await
        .expect("real target writer entered");
    assert_eq!(runtime.document_search.test_work_state(), (false, 1));
    let owner = registry.clone();
    let target = doomed.clone();
    let mut deletion = tokio::spawn(async move { owner.delete_identity(&target, "DELETE").await });
    let close = async {
        loop {
            if observed.recv().await.expect("target lifecycle observation") == "drain" {
                break;
            }
        }
    };
    tokio::select! {
        result = &mut deletion => panic!("root surgery finished before held writer termination: {result:?}"),
        result = tokio::time::timeout(std::time::Duration::from_secs(10),close) => result.expect("target close reached"),
    }
    assert!(!deletion.is_finished());
    assert_eq!(runtime.document_search.test_work_state(), (true, 1));
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &doomed)),
        target_before
    );
    assert_eq!(
        registry
            .list()
            .into_iter()
            .map(|p| p.fingerprint)
            .collect::<Vec<_>>(),
        index_before
    );
    assert_eq!(
        serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap(),
        history_before
    );
    assert_eq!(runtime.store.read_chat(&meta.id).unwrap(), chat_before);
    held.release();
    deletion.await.unwrap().unwrap();
    assert!(!profile_dir(dir.path(), &doomed).exists());
    assert!(!registry.list().iter().any(|p| p.fingerprint == doomed));
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &active)),
        active_before
    );
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &bystander)),
        sibling_before
    );
    assert_eq!(runtime.document_search.test_work_state(), (true, 0));
    runtime.document_search.retry();
    runtime.document_search.schedule_upsert(meta.id.clone());
    runtime.document_search.schedule_delete(meta.id.clone());
    assert_eq!(runtime.document_search.test_work_state(), (true, 0));
    assert!(!profile_dir(dir.path(), &doomed).exists());
}

/// TEST-EVIDENCE: UT-PAP-309
/// CONFORMANCE: REQ-PAP-235 / UT-PAP-309
/// COUNTEREXAMPLE: an upgraded install with no marker reports done,
/// or creating another identity writes a profile-local marker or reports pending.
#[tokio::test]
async fn ut_pap_309_first_open_guide_pending_and_complete() {
    let fresh = TempDir::new().unwrap();
    let registry = start_registry(fresh.path()).await;
    assert_eq!(registry.first_open_guide(), FirstOpenGuide::Pending);
    let marker = fresh.path().join(super::first_open::MARKER_FILE);
    assert!(marker.is_file(), "marker is at the data-dir root");
    assert_eq!(
        crate::library_fs::read_to_string(&marker).unwrap().trim(),
        "pending"
    );
    assert!(
        !marker.starts_with(profile_dir(fresh.path(), &registry.current().fingerprint)),
        "marker is not inside a profile folder"
    );

    registry.complete_first_open_guide().unwrap();
    assert_eq!(registry.first_open_guide(), FirstOpenGuide::Done);
    registry.complete_first_open_guide().unwrap();
    assert_eq!(registry.first_open_guide(), FirstOpenGuide::Done);

    let first = registry.current().fingerprint.clone();
    let second = registry
        .create("Another identity")
        .await
        .unwrap()
        .fingerprint;
    registry.select(&second).await.unwrap();
    assert_eq!(
        registry.first_open_guide(),
        FirstOpenGuide::Done,
        "another identity on this instance stays done"
    );
    assert_eq!(
        crate::library_fs::read_to_string(&marker).unwrap().trim(),
        "done"
    );
    assert!(
        !profile_dir(fresh.path(), &first)
            .join(super::first_open::MARKER_FILE)
            .is_file(),
        "first profile has no marker"
    );
    assert!(
        !profile_dir(fresh.path(), &second)
            .join(super::first_open::MARKER_FILE)
            .is_file(),
        "second profile has no marker"
    );

    let existing = TempDir::new().unwrap();
    let _first = start_registry(existing.path()).await;
    crate::library_fs::remove_file(existing.path().join(super::first_open::MARKER_FILE)).unwrap();
    let upgraded = start_registry(existing.path()).await;
    assert_eq!(
        upgraded.first_open_guide(),
        FirstOpenGuide::Pending,
        "pre-existing index with no marker was never shown"
    );
    assert!(
        !existing
            .path()
            .join(super::first_open::MARKER_FILE)
            .is_file(),
        "reload does not write done over an absent marker"
    );

    assert_eq!(
        super::first_open::present(FirstOpenGuide::Done, false),
        FirstOpenGuide::Done
    );
    assert_eq!(
        super::first_open::present(FirstOpenGuide::Done, true),
        FirstOpenGuide::Pending
    );
    assert!(super::first_open::resolve_force(
        &["--first-open-guide".into()],
        Some("0")
    ));
    assert!(super::first_open::resolve_force(&[], Some("1")));
    assert!(super::first_open::resolve_force(&[], Some("true")));
    assert!(super::first_open::resolve_force(&[], Some("YES")));
    assert!(!super::first_open::resolve_force(&[], Some("0")));
    assert!(!super::first_open::resolve_force(&[], Some("false")));
    assert!(!super::first_open::resolve_force(&[], None));
}

#[tokio::test]
async fn ut_pap_350_unsettled_outgoing_keeps_non_active_identity_bound() {
    // CONFORMANCE: REQ-PAP-245 / UT-PAP-350
    // COUNTEREXAMPLE: switch unbinds A while jobs remain, B's GET lists A's
    // document title, or process start omits a parked identity from the pump
    // targets.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current().fingerprint.clone();
    let job = crate::deliveries::new_job(
        crate::deliveries::DeliveryKind::Send,
        "ab".repeat(32),
        "Ada",
        crate::deliveries::DeliveryPayload::Send {
            document_id: "doc-1".into(),
            document_title: "Switch drain".into(),
            version: Some(0),
            publication_index: Some(0),
        },
        "2026-08-25T07:00:00Z",
    );
    let job_id = job.id.clone();
    registry.current().deliveries.enqueue(job).unwrap();
    let second = registry.create("Other").await.unwrap().fingerprint;
    registry.select(&second).await.unwrap();
    assert!(
        registry.runtime_for(&first).is_some(),
        "A stays bound while jobs remain"
    );
    let b_jobs = registry.current().deliveries.list().unwrap();
    assert!(
        b_jobs.iter().all(|job| job.id != job_id),
        "B must not list A's jobs"
    );
    registry
        .runtime_for(&first)
        .expect("A runtime")
        .deliveries
        .cancel(&job_id, None)
        .unwrap();
    registry.unbind_if_idle(&first).await;
    assert!(
        registry.runtime_for(&first).is_none(),
        "empty queue restores A offline"
    );

    registry.select(&first).await.unwrap();
    let restart_job = crate::deliveries::new_job(
        crate::deliveries::DeliveryKind::Send,
        "cd".repeat(32),
        "Bea",
        crate::deliveries::DeliveryPayload::Send {
            document_id: "doc-2".into(),
            document_title: "Restart drain".into(),
            version: Some(0),
            publication_index: Some(0),
        },
        "2026-08-25T08:00:00Z",
    );
    registry.current().deliveries.enqueue(restart_job).unwrap();
    registry.select(&second).await.unwrap();
    drop(registry);
    let restarted = start_registry(dir.path()).await;
    assert!(
        restarted
            .delivery_pump_targets()
            .iter()
            .any(|fingerprint| fingerprint == &first),
        "process start must include parked identities with unsettled jobs"
    );
    assert!(
        restarted.runtime_for(&first).is_some(),
        "process start must park A's runtime so a drain worker can attach"
    );
}

#[tokio::test]
async fn ut_pap_068_document_owner_survives_selection_and_guards_destruction() {
    // CONFORMANCE: REQ-PAP-090 / UT-PAP-068
    // COUNTEREXAMPLE: selection redirects a document, rebuilds its source/lock state,
    // blocks ordinary work, or retirement destroys an owner with active work.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let a = registry.current();
    let id = a.store.create("A", "plain", "").unwrap().id;
    let b = registry.create("B").await.unwrap().fingerprint;
    let owner = registry.document_owner(&id).await.unwrap();
    assert_eq!(owner.document_id, id);
    assert_eq!(owner.runtime.fingerprint, a.fingerprint);
    registry.select(&b).await.unwrap();
    let rebound = registry.document_owner(&id).await.unwrap();
    assert_eq!(registry.current().fingerprint, b);
    assert!(Arc::ptr_eq(&owner.runtime, &rebound.runtime));
    assert!(matches!(
        registry
            .delete_identity(&a.fingerprint, DELETE_CONFIRMATION)
            .await,
        Err(IdentitiesError::Busy(_))
    ));
    assert!(matches!(
        registry
            .retire(
                &a.fingerprint,
                RETIRE_CONFIRMATION,
                RetireEvidence::LoseContinuity {
                    acknowledgement: CONTINUITY_LOSS.into()
                }
            )
            .await,
        Err(IdentitiesError::Busy(_))
    ));
    let selected = registry.select(&a.fingerprint).await.unwrap();
    macro_rules! same {($($field:ident),*)=>{$(assert!(Arc::ptr_eq(&a.$field,&selected.$field),stringify!($field));)*};}
    same!(
        store,
        folders,
        document_search,
        sources,
        ledger,
        authors,
        reviews,
        shares,
        exports,
        deliveries
    );
    assert_eq!(a.profile_dir, selected.profile_dir);
    assert_eq!(a.identity.fingerprint(), selected.identity.fingerprint());
    registry.select(&b).await.unwrap();
    drop(owner);
    drop(rebound);
    registry
        .retire(
            &a.fingerprint,
            RETIRE_CONFIRMATION,
            RetireEvidence::LoseContinuity {
                acknowledgement: CONTINUITY_LOSS.into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        registry.document_owner(&id).await,
        Err(IdentitiesError::NotFound(_))
    ));
}

#[tokio::test]
async fn ut_pap_068_document_owner_refuses_invalid_missing_and_ambiguous_ids() {
    // CONFORMANCE: REQ-PAP-090 / UT-PAP-068
    // COUNTEREXAMPLE: traversal, absent or duplicate ids choose an arbitrary identity.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let a = registry.current();
    let id = a.store.create("A", "plain", "").unwrap().id;
    let b = registry.create("B").await.unwrap().fingerprint;
    assert!(matches!(
        registry.document_owner("../escape").await,
        Err(IdentitiesError::Invalid(_))
    ));
    assert!(matches!(
        registry.document_owner("missing").await,
        Err(IdentitiesError::NotFound(_))
    ));
    let duplicate = profile_dir(dir.path(), &b).join("documents").join(&id);
    crate::library_fs::create_dir_all(&duplicate).unwrap();
    assert!(matches!(
        registry.document_owner(&id).await,
        Err(IdentitiesError::Conflict(_))
    ));
    assert_eq!(registry.current().fingerprint, a.fingerprint);
    crate::library_fs::remove_dir(&duplicate).unwrap();
    assert_eq!(
        registry
            .document_owner(&id)
            .await
            .unwrap()
            .runtime
            .fingerprint,
        a.fingerprint
    );
}

#[tokio::test]
async fn ut_pap_628_selection_reuses_document_services_before_construction() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: revisiting an identity creates another workspace/search service
    // and schedules unrelated index work before discarding it.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let first = registry.current();
    let second = registry.create("Second").await.unwrap().fingerprint;
    let second_runtime = registry.select(&second).await.unwrap();
    for _ in 0..3 {
        let selected = registry.select(&first.fingerprint).await.unwrap();
        assert!(Arc::ptr_eq(&first.store, &selected.store));
        assert!(Arc::ptr_eq(
            &first.document_search,
            &selected.document_search
        ));
        assert!(Arc::ptr_eq(
            &first.style_workspaces,
            &selected.style_workspaces
        ));
        let selected = registry.select(&second).await.unwrap();
        assert!(Arc::ptr_eq(&second_runtime.store, &selected.store));
        assert!(Arc::ptr_eq(
            &second_runtime.document_search,
            &selected.document_search
        ));
        assert!(Arc::ptr_eq(
            &second_runtime.style_workspaces,
            &selected.style_workspaces
        ));
    }
}

#[tokio::test]
async fn ut_pap_628_local_runtime_does_not_wait_for_network_discovery() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: opening local document services waits for the three-second
    // address discovery deadline even though no peer operation was requested.
    let dir = TempDir::new().unwrap();
    let registry = tokio::time::timeout(
        Duration::from_secs(1),
        IdentityRegistry::start(dir.path(), Transport::LocalOnly),
    )
    .await
    .expect("local runtime must not wait for network discovery")
    .unwrap();
    let runtime = registry.current();
    assert_eq!(
        runtime.p2p.as_ref().unwrap().discovery_waits(),
        0,
        "local runtime must never await address discovery"
    );
    assert_eq!(
        runtime.p2p.as_ref().unwrap().endpoint_id(),
        runtime.fingerprint
    );
    assert!(!runtime.p2p.as_ref().unwrap().accept_requests());
    assert!(runtime.store.list().unwrap().is_empty());
    assert!(!runtime.profile_dir.join("ledger.jsonl.d").exists());
    let node = runtime.p2p.as_ref().unwrap();
    let paths = node.ready_invitation_paths().await.unwrap();
    assert!(!paths.is_empty());
    assert_eq!(node.discovery_waits(), 1);
    assert!(node.consent().list_invitations().unwrap().is_empty());
    registry.drain_transports(Duration::from_secs(1)).await;
    assert!(node.ready_invitation_paths().await.is_err());
    assert!(node.consent().list_invitations().unwrap().is_empty());
}

#[tokio::test]
async fn ut_pap_628_identity_handover_closes_admission_before_background_drain() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: identity selection waits on a peer's close acknowledgement,
    // returns while old admission is open, or drops the retained drain future.
    use futures::FutureExt;
    let dir = TempDir::new().unwrap();
    let registry = IdentityRegistry::start(dir.path(), Transport::LocalOnly)
        .await
        .unwrap();
    let previous = registry.current();
    let node = previous.p2p.as_ref().unwrap();
    let next = registry.create("next").await.unwrap();
    let (release, wait) = tokio::sync::oneshot::channel::<()>();
    let endpoint = node.endpoint.clone();
    let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = completed.clone();
    assert!(node
        .drain
        .set(
            async move {
                endpoint.close().await;
                let _ = wait.await;
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            .boxed()
            .shared()
        )
        .is_ok());
    let selected = tokio::time::timeout(Duration::from_secs(1), registry.select(&next.fingerprint))
        .await
        .expect("handover must not await peer drain")
        .unwrap();
    assert_eq!(selected.fingerprint, next.fingerprint);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), node.endpoint.accept())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!completed.load(std::sync::atomic::Ordering::SeqCst));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), node.shutdown())
        .await
        .unwrap();
    assert!(completed.load(std::sync::atomic::Ordering::SeqCst));
    registry.drain_transports(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_unproven_engine_shutdown_refuses_root_surgery() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: an unsafe engine owner permits direct removal or
    // retirement, changes the registry, or reopens through failure recovery.
    // A deterministic internal error seam models unknown engine quiescence;
    // the separate writer test verifies actual wait/result propagation.
    fn raw_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn visit(base: &Path, at: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            if let Ok(entries) = std::fs::read_dir(at) {
                for entry in entries {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        visit(base, &path, out)
                    } else {
                        out.insert(
                            path.strip_prefix(base).unwrap().to_path_buf(),
                            std::fs::read(path).unwrap(),
                        );
                    }
                }
            }
        }
        let mut out = BTreeMap::new();
        visit(root, root, &mut out);
        out
    }
    let dir = TempDir::new().unwrap();
    let registry = IdentityRegistry::start(dir.path(), Transport::Disabled)
        .await
        .unwrap();
    let active = registry.current().fingerprint.clone();
    let doomed = registry.create("Unsafe target").await.unwrap().fingerprint;
    let runtime = registry.document_runtimes.lock().await[&doomed].clone();
    let meta = runtime
        .store
        .create("Synthetic unsafe shutdown source", "plain", "")
        .unwrap();
    runtime.library_thumbnails.stop().await;
    let mut services = (*runtime).clone();
    services.library_thumbnails = crate::library_thumbnails::LibraryThumbnails::open(
        profile_dir(dir.path(), &doomed),
        profile_dir(dir.path(), &doomed).join("derived"),
        doomed.clone(),
        services.store.clone(),
    );
    let runtime = Arc::new(services);
    registry
        .document_runtimes
        .lock()
        .await
        .insert(doomed.clone(), runtime.clone());
    let expected_thumbnail = runtime.library_thumbnails.retry(&meta.id).unwrap();
    assert_eq!(
        expected_thumbnail,
        serde_json::json!({"state":"pending","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    let mut close = runtime.document_search.close();
    close.keep_closed();
    close.drain().await.unwrap();
    runtime.document_search.test_mark_unsafe_shutdown();
    let root = profile_dir(dir.path(), &doomed);
    let before = raw_tree(&root);
    let other = tree_snapshot(&profile_dir(dir.path(), &active));
    let index = std::fs::read(index_path(dir.path())).unwrap();
    let document = runtime.store.read(&meta.id).unwrap();
    let chat = runtime.store.read_chat(&meta.id).unwrap();
    let history = serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap();
    assert!(
        matches!(registry.delete_identity(&doomed,"DELETE").await,Err(IdentitiesError::Corrupt(error)) if error.contains("shutdown could not prove"))
    );
    assert_eq!(raw_tree(&root), before);
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
    assert!(
        matches!(registry.retire(&doomed,RETIRE_CONFIRMATION,RetireEvidence::LoseContinuity{acknowledgement:CONTINUITY_LOSS.into()}).await,Err(IdentitiesError::Corrupt(error)) if error.contains("shutdown could not prove"))
    );
    assert_eq!(raw_tree(&root), before);
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
    assert_eq!(runtime.store.read(&meta.id).unwrap().meta, document.meta);
    assert_eq!(
        runtime.store.read(&meta.id).unwrap().body_html,
        document.body_html
    );
    assert_eq!(runtime.store.read_chat(&meta.id).unwrap(), chat);
    assert_eq!(
        serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap(),
        history
    );
    close.resume_live();
    runtime.document_search.retry();
    assert_eq!(runtime.document_search.test_work_state(), (true, 0));
    assert!(close.drain().await.is_err());
    assert_eq!(
        runtime
            .library_thumbnails
            .retry(&meta.id)
            .expect("unsafe search refusal preserves canonical thumbnail admission"),
        expected_thumbnail
    );
}

/// The same actual writer ordering assertion runs on old and corrected source.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_real_upsert_cannot_outlive_identity_removal() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: actual deletion returns or changes the target while a
    // genuinely scheduled search upsert is still held before its real writes.
    struct Held {
        released: Mutex<bool>,
        wake: std::sync::Condvar,
        entered: tokio::sync::Notify,
        first: std::sync::atomic::AtomicBool,
    }
    impl Held {
        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }
    struct Release(Arc<Held>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let dir = TempDir::new().unwrap();
    let registry = Arc::new(
        IdentityRegistry::start(dir.path(), Transport::Disabled)
            .await
            .unwrap(),
    );
    let active = registry.current().fingerprint.clone();
    let doomed = registry
        .create("Actual ordering target")
        .await
        .unwrap()
        .fingerprint;
    let runtime = registry.document_runtimes.lock().await[&doomed].clone();
    let meta = runtime
        .store
        .create("Real writer ordering", "plain", "")
        .unwrap();
    runtime.library_thumbnails.stop().await;
    runtime.document_search.retry();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while runtime.document_search.test_scheduled()
            || runtime.document_search.status().health != crate::search::SearchHealth::Ready
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("existing real startup index settled");
    let held = Arc::new(Held {
        released: Mutex::new(false),
        wake: std::sync::Condvar::new(),
        entered: tokio::sync::Notify::new(),
        first: std::sync::atomic::AtomicBool::new(false),
    });
    let _release = Release(held.clone());
    let writer = held.clone();
    let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
    runtime
        .document_search
        .test_observe_work(Arc::new(move |phase| {
            events.send(phase.to_owned()).ok();
            if phase == "incremental"
                && !writer.first.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                writer.entered.notify_one();
                let mut released = writer.released.lock().unwrap();
                while !*released {
                    released = writer.wake.wait(released).unwrap();
                }
            }
        }));
    runtime
        .store
        .update(
            &meta.id,
            None,
            Some("<p>A genuine saved body change requires this index replacement.</p>"),
            "",
            None,
        )
        .unwrap();
    runtime.document_search.schedule_upsert(meta.id.clone());
    tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
        .await
        .expect("actual upsert entered before writes");
    let target_before = tree_snapshot(&profile_dir(dir.path(), &doomed));
    let active_before = tree_snapshot(&profile_dir(dir.path(), &active));
    let history_before =
        serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap();
    let chat_before = runtime.store.read_chat(&meta.id).unwrap();
    let index_before = std::fs::read(index_path(dir.path())).unwrap();
    let owner = registry.clone();
    let target = doomed.clone();
    let mut deletion = tokio::spawn(async move { owner.delete_identity(&target, "DELETE").await });
    let entered = async {
        loop {
            if observed.recv().await.expect("lifecycle phase") == "drain" {
                return;
            }
        }
    };
    tokio::select! {
        result=&mut deletion=>panic!("identity removal returned while real upsert was held: {result:?}"),
        result=tokio::time::timeout(std::time::Duration::from_secs(10),entered)=>result.expect("actual deletion drain entered"),
    }
    assert!(!deletion.is_finished());
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &doomed)),
        target_before
    );
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index_before);
    assert_eq!(
        serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap(),
        history_before
    );
    assert_eq!(runtime.store.read_chat(&meta.id).unwrap(), chat_before);
    held.release();
    deletion.await.unwrap().unwrap();
    assert!(!profile_dir(dir.path(), &doomed).exists());
    assert!(!registry.list().iter().any(|p| p.fingerprint == doomed));
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &active)),
        active_before
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_uncached_foreign_factories_and_writers_drain_before_lifecycle() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: a real foreign factory reaches constructors after closure,
    // or an uncached foreign writer survives deletion/retirement and recreates its root.
    struct Held {
        released: Mutex<bool>,
        wake: std::sync::Condvar,
        entered: tokio::sync::Notify,
        first: std::sync::atomic::AtomicBool,
    }
    impl Held {
        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }
    struct Release(Arc<Held>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    for phase in ["foreign-factory", "incremental"] {
        for retire in [false, true] {
            let dir = TempDir::new().unwrap();
            let registry = Arc::new(start_registry(dir.path()).await);
            let active = registry.current().fingerprint.clone();
            let doomed = registry
                .create("Foreign lifecycle")
                .await
                .unwrap()
                .fingerprint;
            let runtime = registry.document_runtimes.lock().await[&doomed].clone();
            runtime.library_thumbnails.stop().await;
            let meta = runtime
                .store
                .create("Foreign actual source", "plain", "")
                .unwrap();
            let mut settled = runtime.document_search.close();
            settled.drain().await.unwrap();
            settled.resume_live();
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while runtime.document_search.test_scheduled()
                    || runtime.document_search.test_work_state().1 != 0
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let view = registry
                .list()
                .into_iter()
                .find(|p| p.fingerprint == doomed)
                .unwrap();
            let foreign = if phase == "incremental" {
                let service = registry.foreign_search_target(&view).unwrap();
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    while service.test_scheduled() || service.test_work_state().1 != 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                Some(service)
            } else {
                None
            };
            registry.document_runtimes.lock().await.remove(&doomed); // Actual no-cached-runtime lifecycle.
            let held = Arc::new(Held {
                released: Mutex::new(false),
                wake: std::sync::Condvar::new(),
                entered: tokio::sync::Notify::new(),
                first: std::sync::atomic::AtomicBool::new(false),
            });
            let _release = Release(held.clone());
            let writer = held.clone();
            let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
            runtime
                .document_search
                .test_observe_work(Arc::new(move |p| {
                    events.send(p.to_owned()).ok();
                    if p == phase && !writer.first.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        writer.entered.notify_one();
                        let mut released = writer.released.lock().unwrap();
                        while !*released {
                            released = writer.wake.wait(released).unwrap();
                        }
                    }
                }));
            let factory = if let Some(service) = &foreign {
                runtime
                    .store
                    .update(
                        &meta.id,
                        None,
                        Some("<p>Foreign saved replacement</p>"),
                        "",
                        None,
                    )
                    .unwrap();
                service.schedule_upsert(meta.id.clone());
                None
            } else {
                let owner = registry.clone();
                let target = view.clone();
                Some(tokio::task::spawn_blocking(move || {
                    owner.foreign_search_target(&target)
                }))
            };
            tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
                .await
                .unwrap();
            assert_eq!(runtime.document_search.test_work_state(), (false, 1));
            let root = profile_dir(dir.path(), &doomed);
            let before = tree_snapshot(&root);
            let other = tree_snapshot(&profile_dir(dir.path(), &active));
            let document = serde_json::to_value(runtime.store.read(&meta.id).unwrap()).unwrap();
            let history =
                serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap();
            let chat = runtime.store.read_chat(&meta.id).unwrap();
            let index = std::fs::read(index_path(dir.path())).unwrap();
            let owner = registry.clone();
            let target = doomed.clone();
            let mut deletion = tokio::spawn(async move {
                if retire {
                    owner
                        .retire(
                            &target,
                            RETIRE_CONFIRMATION,
                            RetireEvidence::LoseContinuity {
                                acknowledgement: CONTINUITY_LOSS.into(),
                            },
                        )
                        .await
                } else {
                    owner.delete_identity(&target, "DELETE").await
                }
            });
            tokio::select! { result=&mut deletion=>panic!("uncached lifecycle finished before held {phase}: {result:?}"), result=tokio::time::timeout(std::time::Duration::from_secs(10),async{loop{if observed.recv().await.unwrap()=="drain"{break}}})=>result.unwrap(), }
            assert!(!deletion.is_finished());
            assert_eq!(runtime.document_search.test_work_state(), (true, 1));
            assert_eq!(tree_snapshot(&root), before);
            assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
            assert_eq!(
                serde_json::to_value(runtime.store.read(&meta.id).unwrap()).unwrap(),
                document
            );
            assert_eq!(
                serde_json::to_value(runtime.store.history_envelope(&meta.id).unwrap()).unwrap(),
                history
            );
            assert_eq!(runtime.store.read_chat(&meta.id).unwrap(), chat);
            held.release();
            let factory = if let Some(factory) = factory {
                Some(factory.await.unwrap().unwrap())
            } else {
                None
            };
            deletion.await.unwrap().unwrap();
            assert!(!root.exists());
            assert!(!registry.list().iter().any(|p| p.fingerprint == doomed));
            assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
            assert!(registry.foreign_search_target(&view).is_err());
            assert!(!root.exists());
            for service in foreign.into_iter().chain(factory) {
                assert_eq!(service.test_work_state(), (true, 0));
                service.retry();
                service.schedule_upsert(meta.id.clone());
                service.schedule_delete(meta.id.clone());
                assert_eq!(service.test_work_state(), (true, 0));
            }
            assert!(!root.exists());
            if retire {
                let retired = registry.list_retired();
                assert_eq!(retired.len(), 1);
                let moved = registry.retired_profile_path(&doomed).unwrap();
                assert_eq!(tree_snapshot(&moved), before);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_explicit_promotion_resets_only_after_actual_index_commit() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: failed actual index publication clears a search tombstone,
    // successful explicit restore inherits closure, or stale recovery reopens old writers.
    let dir = TempDir::new().unwrap();
    let registry = start_registry(dir.path()).await;
    let active = registry.current().fingerprint.clone();
    let doomed = registry
        .create("Promotion lifecycle")
        .await
        .unwrap()
        .fingerprint;
    let backup = registry.backup(&doomed).unwrap();
    let runtime = registry.document_runtimes.lock().await[&doomed].clone();
    registry.delete_identity(&doomed, "DELETE").await.unwrap();
    let root = profile_dir(dir.path(), &doomed);
    let mut stale = runtime.document_search.close();
    stale.keep_closed();
    stale.drain().await.unwrap();
    let other = tree_snapshot(&profile_dir(dir.path(), &active));
    let index = std::fs::read(index_path(dir.path())).unwrap();
    let profiles = registry
        .list()
        .iter()
        .map(|p| p.fingerprint.clone())
        .collect::<Vec<_>>();
    // A real nonempty directory obstructs atomic replacement of index.json.
    let saved = dir.path().join("saved-index-for-obstruction");
    std::fs::rename(index_path(dir.path()), &saved).unwrap();
    std::fs::create_dir(index_path(dir.path())).unwrap();
    std::fs::write(
        index_path(dir.path()).join("refuse-replacement"),
        b"retained actual filesystem obstruction",
    )
    .unwrap();
    assert!(matches!(
        registry
            .restore(
                backup.export.backup.as_bytes(),
                &backup.export.recovery_code,
                "Refused promotion"
            )
            .await,
        Err(IdentitiesError::Io(_))
    ));
    assert!(!root.exists());
    assert_eq!(std::fs::read(&saved).unwrap(), index);
    assert_eq!(
        std::fs::read(index_path(dir.path()).join("refuse-replacement")).unwrap(),
        b"retained actual filesystem obstruction"
    );
    assert_eq!(
        registry
            .list()
            .iter()
            .map(|p| p.fingerprint.clone())
            .collect::<Vec<_>>(),
        profiles
    );
    assert_eq!(runtime.document_search.test_work_state(), (true, 0));
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
    assert!(crate::search::admit_factory(&root).is_err());
    assert!(!root.exists());
    std::fs::remove_dir_all(index_path(dir.path())).unwrap();
    std::fs::rename(&saved, index_path(dir.path())).unwrap();
    let restored = registry
        .restore(
            backup.export.backup.as_bytes(),
            &backup.export.recovery_code,
            "Fresh promotion",
        )
        .await
        .unwrap();
    assert_eq!(restored.fingerprint, doomed);
    let fresh = registry.document_runtimes.lock().await[&doomed].clone();
    let mut drained = fresh.document_search.close();
    drained.drain().await.unwrap();
    drained.resume_live();
    stale.resume_live();
    assert_eq!(runtime.document_search.test_work_state(), (true, 0));
    let doc = fresh
        .store
        .create("Usable restored document", "plain", "")
        .unwrap();
    assert_eq!(
        fresh.store.read(&doc.id).unwrap().meta.title,
        "Usable restored document"
    );
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
    assert!(registry.list().iter().any(|p| p.fingerprint == doomed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_cancelled_search_wait_keeps_thumbnail_admission_live() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: the newly awaited search barrier closes live thumbnails
    // before cancellation, or cancellation changes source/index/bystanders.
    struct Held {
        released: Mutex<bool>,
        wake: std::sync::Condvar,
        entered: tokio::sync::Notify,
        first: std::sync::atomic::AtomicBool,
    }
    impl Held {
        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }
    struct Release(Arc<Held>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    struct Abort(tokio::task::AbortHandle);
    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let dir = TempDir::new().unwrap();
    let derived = TempDir::new().unwrap();
    let registry = Arc::new(
        IdentityRegistry::start_with_derived_root(dir.path(), derived.path(), Transport::Disabled)
            .await
            .unwrap(),
    );
    let active = registry.current().fingerprint.clone();
    // The exact external-root baseline also covers the bystander cache.
    // Drain its admitted startup work before comparing disposable bytes.
    let mut active_search = registry.current().document_search.close();
    active_search.keep_closed();
    active_search.drain().await.unwrap();
    let target = registry
        .create("Cancelled search target")
        .await
        .unwrap()
        .fingerprint;
    let prior = registry.document_runtimes.lock().await[&target].clone();
    prior.library_thumbnails.stop().await;
    let mut fresh = (*prior).clone();
    fresh.library_thumbnails = crate::library_thumbnails::LibraryThumbnails::open(
        profile_dir(dir.path(), &target),
        derived.path().join(&target),
        target.clone(),
        fresh.store.clone(),
    );
    let runtime = Arc::new(fresh);
    registry
        .document_runtimes
        .lock()
        .await
        .insert(target.clone(), runtime.clone());
    let meta = runtime
        .store
        .create("Cancel preserved source", "plain", "")
        .unwrap();
    let thumb = runtime.library_thumbnails.retry(&meta.id).unwrap();
    assert_eq!(
        thumb,
        serde_json::json!({"state":"pending","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    let mut settled = runtime.document_search.close();
    settled.drain().await.unwrap();
    settled.resume_live();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while runtime.document_search.test_scheduled()
            || runtime.document_search.test_work_state().1 != 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let held = Arc::new(Held {
        released: Mutex::new(false),
        wake: std::sync::Condvar::new(),
        entered: tokio::sync::Notify::new(),
        first: std::sync::atomic::AtomicBool::new(false),
    });
    let _release = Release(held.clone());
    let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let writer = held.clone();
    runtime
        .document_search
        .test_observe_work(Arc::new(move |phase| {
            events.send(phase.to_owned()).ok();
            if phase == "incremental"
                && !writer.first.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                writer.entered.notify_one();
                let mut released = writer.released.lock().unwrap();
                while !*released {
                    released = writer.wake.wait(released).unwrap();
                }
            }
        }));
    runtime
        .store
        .update(
            &meta.id,
            None,
            Some("<p>Cancellation source remains exact.</p>"),
            "",
            None,
        )
        .unwrap();
    runtime.document_search.schedule_upsert(meta.id.clone());
    tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
        .await
        .unwrap();
    let before = tree_snapshot(&profile_dir(dir.path(), &target));
    let other = tree_snapshot(&profile_dir(dir.path(), &active));
    let index = std::fs::read(index_path(dir.path())).unwrap();
    let external_before = tree_snapshot(derived.path());
    let owner = registry.clone();
    let doomed = target.clone();
    let deletion = tokio::spawn(async move { owner.delete_identity(&doomed, "DELETE").await });
    let _abort = Abort(deletion.abort_handle());
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while observed.recv().await.unwrap() != "drain" {}
    })
    .await
    .unwrap();
    assert!(!deletion.is_finished());
    deletion.abort();
    assert!(matches!(deletion.await,Err(e)if e.is_cancelled()));
    assert_eq!(tree_snapshot(derived.path()), external_before);
    while let Ok(phase) = observed.try_recv() {
        assert!(!phase.starts_with("external-cleanup"));
    }
    held.release();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while observed.recv().await.unwrap() != "recovered" {}
    })
    .await
    .unwrap();
    let mut final_close = runtime.document_search.close();
    final_close.keep_closed();
    final_close.drain().await.unwrap();
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &target)), before);
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
    assert_eq!(
        runtime
            .library_thumbnails
            .retry(&meta.id)
            .expect("cancelled search drain must not stop live thumbnail admission"),
        thumb
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_runtime_factory_is_fenced_before_key_or_store_creation() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: a stale constructor generates a key/root after removal,
    // or surgery passes an actual admitted constructor before it finishes.
    struct Held {
        released: Mutex<bool>,
        wake: std::sync::Condvar,
        entered: tokio::sync::Notify,
        first: std::sync::atomic::AtomicBool,
    }
    impl Held {
        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }
    struct Release(Arc<Held>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let dir = TempDir::new().unwrap();
    let registry = Arc::new(start_registry(dir.path()).await);
    let active = registry.current().fingerprint.clone();
    let stale = registry
        .create("Stale constructor")
        .await
        .unwrap()
        .fingerprint;
    registry.delete_identity(&stale, "DELETE").await.unwrap();
    let root = profile_dir(dir.path(), &stale);
    let index = std::fs::read(index_path(dir.path())).unwrap();
    let other = tree_snapshot(&profile_dir(dir.path(), &active));
    let refused = build_runtime(
        &root,
        None,
        &stale,
        Transport::Disabled,
        None,
        None,
        false,
        None,
    )
    .await;
    assert!(
        !root.exists(),
        "stale runtime constructor recreated a removed profile/key (returned_error={})",
        refused.is_err()
    );
    assert!(
        matches!(refused,Err(IdentitiesError::Corrupt(ref e))if e.contains("Search owner is closed")),
        "stale runtime construction must refuse before key/root writes"
    );
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
    let target = registry
        .create("Held constructor")
        .await
        .unwrap()
        .fingerprint;
    let runtime = registry.document_runtimes.lock().await[&target].clone();
    runtime.library_thumbnails.stop().await;
    let mut settled = runtime.document_search.close();
    settled.drain().await.unwrap();
    settled.resume_live();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while runtime.document_search.test_scheduled()
            || runtime.document_search.test_work_state().1 != 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    registry.document_runtimes.lock().await.remove(&target);
    let held = Arc::new(Held {
        released: Mutex::new(false),
        wake: std::sync::Condvar::new(),
        entered: tokio::sync::Notify::new(),
        first: std::sync::atomic::AtomicBool::new(false),
    });
    let _release = Release(held.clone());
    let writer = held.clone();
    let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
    runtime
        .document_search
        .test_observe_work(Arc::new(move |phase| {
            events.send(phase.to_owned()).ok();
            if phase == "foreign-factory"
                && !writer.first.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                writer.entered.notify_one();
                let mut released = writer.released.lock().unwrap();
                while !*released {
                    released = writer.wake.wait(released).unwrap();
                }
            }
        }));
    let path = profile_dir(dir.path(), &target);
    let target_before = tree_snapshot(&path);
    let index = std::fs::read(index_path(dir.path())).unwrap();
    let construction_target = target.clone();
    let constructing = tokio::spawn(async move {
        build_runtime(
            &path,
            None,
            &construction_target,
            Transport::Disabled,
            None,
            None,
            false,
            None,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
        .await
        .unwrap();
    let owner = registry.clone();
    let doomed = target.clone();
    let mut deletion = tokio::spawn(async move { owner.delete_identity(&doomed, "DELETE").await });
    tokio::select! {result=&mut deletion=>panic!("deletion outlived no constructor barrier: {result:?}"),result=tokio::time::timeout(std::time::Duration::from_secs(10),async{while observed.recv().await.unwrap()!="drain"{}})=>result.unwrap(),}
    assert_eq!(runtime.document_search.test_work_state(), (true, 1));
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &target)),
        target_before
    );
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
    held.release();
    let built = constructing.await.unwrap().unwrap();
    deletion.await.unwrap().unwrap();
    assert!(!profile_dir(dir.path(), &target).exists());
    assert_eq!(built.document_search.test_work_state(), (true, 0));
    built.document_search.retry();
    assert!(!profile_dir(dir.path(), &target).exists());
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
}

// Unix-only: this test simulates the failure by changing Unix file
// permissions, which Windows does not have (issue #1169 ports it).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_external_cleanup_cannot_delete_restored_cache_generation() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: held old cleanup captures a reusable fingerprint path,
    // then deletes the actually restored owner's complete new search cache.
    fn digest(root: &Path) -> BTreeMap<String, String> {
        fn walk(root: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
            for entry in std::fs::read_dir(at).unwrap() {
                let path = entry.unwrap().path();
                let relative = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if path.is_dir() {
                    out.insert(relative, "directory".into());
                    walk(root, &path, out);
                } else {
                    out.insert(relative, sha256_hex(&std::fs::read(path).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        if root.exists() {
            walk(root, root, &mut out);
        }
        out
    }
    struct Held {
        released: Mutex<bool>,
        wake: std::sync::Condvar,
        entered: tokio::sync::Notify,
        finished: tokio::sync::Notify,
        failed: std::sync::atomic::AtomicBool,
    }
    impl Held {
        fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }
    struct Release(Arc<Held>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    struct Mode(std::path::PathBuf);
    impl Drop for Mode {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
    for retiring in [false, true] {
        for cleanup_error in [false, true] {
            let dir = TempDir::new().unwrap();
            let derived = TempDir::new().unwrap();
            let registry = IdentityRegistry::start_with_derived_root(
                dir.path(),
                derived.path(),
                Transport::Disabled,
            )
            .await
            .unwrap();
            let active = registry.current().fingerprint.clone();
            let target = registry
                .create("External cleanup generation")
                .await
                .unwrap()
                .fingerprint;
            let old = registry.document_runtimes.lock().await[&target].clone();
            let doc = old.store.create("Old cache source", "plain", "").unwrap();
            old.store
                .update(
                    &doc.id,
                    None,
                    Some("<p>Old retired source remains authoritative.</p>"),
                    "",
                    None,
                )
                .unwrap();
            old.library_thumbnails.stop().await;
            let mut settled = old.document_search.close();
            settled.keep_closed();
            settled.drain().await.unwrap();
            let old_source = tree_snapshot(&profile_dir(dir.path(), &target));
            let other = tree_snapshot(&profile_dir(dir.path(), &active));
            let backup = registry.backup(&target).unwrap();
            let held = Arc::new(Held {
                released: Mutex::new(false),
                wake: std::sync::Condvar::new(),
                entered: tokio::sync::Notify::new(),
                finished: tokio::sync::Notify::new(),
                failed: std::sync::atomic::AtomicBool::new(false),
            });
            let _release = Release(held.clone());
            let cleanup = held.clone();
            old.document_search
                .test_observe_work(Arc::new(move |phase| {
                    if phase == "external-cleanup" {
                        cleanup.entered.notify_one();
                        let mut released = cleanup.released.lock().unwrap();
                        while !*released {
                            released = cleanup.wake.wait(released).unwrap();
                        }
                    }
                    if phase == "external-cleanup-error" {
                        cleanup
                            .failed
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    if phase == "external-cleanup-finished" {
                        cleanup.finished.notify_one();
                    }
                }));
            if retiring {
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
            } else {
                registry.delete_identity(&target, "DELETE").await.unwrap();
            }
            tokio::time::timeout(std::time::Duration::from_secs(10), held.entered.notified())
                .await
                .unwrap();
            let canonical = derived.path().join(&target);
            let canonical_was_absent = !canonical.exists();
            registry
                .restore(
                    backup.export.backup.as_bytes(),
                    &backup.export.recovery_code,
                    "Restored cache generation",
                )
                .await
                .unwrap();
            let fresh = registry.document_runtimes.lock().await[&target].clone();
            fresh.library_thumbnails.stop().await;
            let new_doc = fresh
                .store
                .create("New restored cache source", "plain", "")
                .unwrap();
            fresh
                .store
                .update(
                    &new_doc.id,
                    None,
                    Some("<h1>New restored cache generation</h1>"),
                    "",
                    None,
                )
                .unwrap();
            fresh
                .store
                .append_chat(
                    &new_doc.id,
                    &[crate::store::ChatTurn::now(
                        "user",
                        "Synthetic restored cache fixture",
                    )],
                )
                .unwrap();
            fresh.document_search.retry();
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while fresh.document_search.test_scheduled()
                    || fresh.document_search.test_work_state().1 != 0
                    || fresh.document_search.status().health != crate::search::SearchHealth::Ready
                {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let new_cache = digest(&canonical);
            assert!(!new_cache.is_empty());
            let new_source = tree_snapshot(&profile_dir(dir.path(), &target));
            let history =
                serde_json::to_value(fresh.store.history_envelope(&new_doc.id).unwrap()).unwrap();
            let chat = fresh.store.read_chat(&new_doc.id).unwrap();
            let quarantine = std::fs::read_dir(derived.path())
                .unwrap()
                .filter_map(|e| {
                    let p = e.unwrap().path();
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(&format!(".retired-search-cache-{target}-"))
                        .then_some(p)
                })
                .collect::<Vec<_>>();
            let _mode = if cleanup_error && !quarantine.is_empty() {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&quarantine[0], std::fs::Permissions::from_mode(0o555))
                    .unwrap();
                Some(Mode(quarantine[0].clone()))
            } else {
                None
            };
            held.release();
            tokio::time::timeout(std::time::Duration::from_secs(10), held.finished.notified())
                .await
                .unwrap();
            assert_eq!(
                digest(&canonical),
                new_cache,
                "old cleanup removed or changed restored generation cache"
            );
            assert_eq!(tree_snapshot(&profile_dir(dir.path(), &target)), new_source);
            assert_eq!(
                serde_json::to_value(fresh.store.history_envelope(&new_doc.id).unwrap()).unwrap(),
                history
            );
            assert_eq!(fresh.store.read_chat(&new_doc.id).unwrap(), chat);
            assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
            assert!(
                canonical_was_absent,
                "normal completed decision removes canonical old cache authority before restore"
            );
            assert_eq!(quarantine.len(), 1);
            assert_eq!(
                held.failed.load(std::sync::atomic::Ordering::SeqCst),
                cleanup_error
            );
            if cleanup_error {
                assert!(quarantine[0].exists());
                drop(_mode);
                std::fs::remove_dir_all(&quarantine[0]).unwrap();
            } else {
                assert!(!quarantine[0].exists());
            }
            if retiring {
                let retired = registry.retired_profile_path(&target).unwrap();
                assert_eq!(tree_snapshot(&retired), old_source);
            } else {
                assert!(!profile_dir(dir.path(), &target)
                    .join("documents")
                    .join(&doc.id)
                    .exists());
            }
        }
    }
}

// Unix-only: this test simulates the failure by changing Unix file
// permissions, which Windows does not have (issue #1169 ports it).
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_external_cleanup_refusals_never_dispatch_reusable_paths() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: absent, nonce, collision, rename or permission failures
    // enqueue canonical-path deletion or change source/index/cache baselines.
    use std::os::unix::fs::PermissionsExt;
    struct Mode(PathBuf);
    impl Drop for Mode {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
    let dir = TempDir::new().unwrap();
    let derived = TempDir::new().unwrap();
    let registry =
        IdentityRegistry::start_with_derived_root(dir.path(), derived.path(), Transport::Disabled)
            .await
            .unwrap();
    let target = registry.current().fingerprint.clone();
    let runtime = registry.current();
    runtime.library_thumbnails.stop().await;
    let mut closed = runtime.document_search.close();
    closed.keep_closed();
    closed.drain().await.unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    runtime
        .document_search
        .test_observe_work(Arc::new(move |phase| {
            sink.lock().unwrap().push(phase.to_owned());
        }));
    let cache = derived.path().join(&target);
    std::fs::remove_dir_all(&cache).unwrap();
    let authoritative = tree_snapshot(&profile_dir(dir.path(), &target));
    let index = std::fs::read(index_path(dir.path())).unwrap();
    registry.remove_derived_later_with_nonce(&target, || {
        panic!("absent cache must not ask for a nonce")
    });
    assert!(!cache.exists());
    assert!(events.lock().unwrap().is_empty());
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("sentinel"), b"unchanged derived bytes").unwrap();
    let baseline = tree_snapshot(derived.path());
    registry.remove_derived_later_with_nonce(&target, || {
        Err(io::Error::other("synthetic nonce refusal"))
    });
    assert_eq!(tree_snapshot(derived.path()), baseline);
    assert!(events.lock().unwrap().is_empty());
    let collision = derived
        .path()
        .join(format!(".retired-search-cache-{target}-occupied"));
    std::fs::create_dir(&collision).unwrap();
    std::fs::write(collision.join("older-trash"), b"older generation").unwrap();
    let collision_baseline = tree_snapshot(derived.path());
    registry.remove_derived_later_with_nonce(&target, || Ok("occupied".into()));
    assert_eq!(tree_snapshot(derived.path()), collision_baseline);
    assert!(events.lock().unwrap().is_empty());
    // A malformed file cache causes actual rename(file, reserved directory)
    // to fail; the reservation is removed and the canonical file is retained.
    std::fs::remove_dir_all(&cache).unwrap();
    std::fs::write(&cache, b"malformed cache file").unwrap();
    let file_baseline = tree_snapshot(derived.path());
    registry.remove_derived_later_with_nonce(&target, || Ok("rename-refused".into()));
    assert_eq!(tree_snapshot(derived.path()), file_baseline);
    assert!(events.lock().unwrap().is_empty());
    std::fs::remove_file(&cache).unwrap();
    std::fs::create_dir(&cache).unwrap();
    std::fs::write(cache.join("sentinel"), b"permission preserved").unwrap();
    let denied_baseline = tree_snapshot(derived.path());
    let mode = Mode(derived.path().to_path_buf());
    std::fs::set_permissions(derived.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    registry.remove_derived_later_with_nonce(&target, || Ok("permission-refused".into()));
    assert_eq!(tree_snapshot(derived.path()), denied_baseline);
    assert!(events.lock().unwrap().is_empty());
    drop(mode);
    assert_eq!(
        tree_snapshot(&profile_dir(dir.path(), &target)),
        authoritative
    );
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
}

// Needs the protected library's change tracking, which the first Windows
// release defers (REQ-PAP-413, issue #1164).
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ut_pap_201_external_cache_survives_actual_live_removal_refusal() {
    // CONFORMANCE: REQ-PAP-173 / UT-PAP-201
    // COUNTEREXAMPLE: an actual live removal refusal quarantines/deletes its
    // external cache, changes authoritative bytes, or leaves search unusable.
    fn derived_inventory(root: &Path, target: &str) -> BTreeMap<String, Vec<u8>> {
        let preview = format!("{target}/library-thumbnails-v1");
        tree_snapshot(root)
            .into_iter()
            .filter(|(path, _)| path != &preview && !path.starts_with(&(preview.clone() + "/")))
            .collect()
    }
    let dir = TempDir::new().unwrap();
    let derived = TempDir::new().unwrap();
    let registry =
        IdentityRegistry::start_with_derived_root(dir.path(), derived.path(), Transport::Disabled)
            .await
            .unwrap();
    let active = registry.current().fingerprint.clone();
    // The exact external-root baseline also covers the bystander cache.
    // Drain its admitted startup work before comparing disposable bytes.
    let mut active_search = registry.current().document_search.close();
    active_search.keep_closed();
    active_search.drain().await.unwrap();
    let target = registry
        .create("Refused external target")
        .await
        .unwrap()
        .fingerprint;
    let runtime = registry.document_runtimes.lock().await[&target].clone();
    runtime.library_thumbnails.stop().await;
    let doc = runtime
        .store
        .create("Refused external source", "plain", "")
        .unwrap();
    runtime
        .store
        .update(
            &doc.id,
            None,
            Some("<p>Exact refused external source</p>"),
            "",
            None,
        )
        .unwrap();
    runtime.document_search.schedule_upsert(doc.id.clone());
    let closed = runtime.document_search.close();
    closed.drain().await.unwrap();
    let cache = derived_inventory(derived.path(), &target);
    let source = tree_snapshot(&profile_dir(dir.path(), &target));
    let other = tree_snapshot(&profile_dir(dir.path(), &active));
    let index = std::fs::read(index_path(dir.path())).unwrap();
    struct Refuse;
    impl crate::library_fs::ReadAuthority for Refuse {
        fn ensure_write(&self) -> io::Result<()> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        fn exists(&self, _: &Path) -> io::Result<bool> {
            Ok(true)
        }
        fn read(&self, _: &Path, b: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
            b
        }
    }
    let journal = crate::library_fs::Journal::open(
        &profile_dir(dir.path(), &target),
        &dir.path().join("refusal-support"),
    )
    .unwrap();
    journal.set_authority(Some(Arc::new(Refuse))).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    runtime
        .document_search
        .test_observe_work(Arc::new(move |phase| {
            sink.lock().unwrap().push(phase.to_owned());
        }));
    assert!(
        matches!(registry.delete_identity(&target,"DELETE").await,Err(IdentitiesError::Io(ref e))if e.kind()==io::ErrorKind::PermissionDenied)
    );
    journal.set_authority(None).unwrap();
    // The existing successful refusal recovery intentionally resumes previews.
    // Prove actual admission, then drain it before inventory; only its documented
    // target subtree may have progressed, every other derived byte is retained.
    assert_eq!(
        runtime
            .library_thumbnails
            .retry(&doc.id)
            .expect("failed live removal resumes actual thumbnail admission"),
        serde_json::json!({"state":"pending","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null})
    );
    runtime.library_thumbnails.stop().await;
    // The prior admitted work was fully drained before the derived baseline;
    // disposal itself must not run on a refused identity decision.
    assert!(!events
        .lock()
        .unwrap()
        .iter()
        .any(|p| p.starts_with("external-cleanup")));
    let mut final_close = runtime.document_search.close();
    final_close.drain().await.unwrap();
    assert_eq!(derived_inventory(derived.path(), &target), cache);
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &target)), source);
    assert_eq!(tree_snapshot(&profile_dir(dir.path(), &active)), other);
    assert_eq!(std::fs::read(index_path(dir.path())).unwrap(), index);
    final_close.resume_live();
    assert!(!runtime.document_search.test_work_state().0);
    let visible = runtime
        .document_search
        .search("Refused", false, 20, "Target")
        .unwrap();
    assert!(
        visible.results.iter().any(|row| row.document_id == doc.id),
        "ordinary refusal leaves actual search usable"
    );
}

#[path = "preparation_epoch_tests.rs"]
mod preparation_epoch_tests;

#[test]
fn ut_pap_1076_every_profile_is_swept_and_a_damaged_one_is_skipped() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-1076
    // COUNTEREXAMPLE: one identity whose folder index cannot be read stops
    // the sweep of the others, or loses files while it is damaged.
    let data = TempDir::new().unwrap();
    let profiles = profiles_dir(data.path());
    let pages = |profile: &Path| -> Vec<std::path::PathBuf> {
        let records = profile
            .join(crate::library_folders::FILE_NAME)
            .with_extension("records");
        let mut pages: Vec<_> = std::fs::read_dir(records)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        pages.sort();
        pages
    };
    let mut made = Vec::new();
    for name in ["a", "b"] {
        let profile = profiles.join(name.repeat(64));
        let folders = crate::library_folders::FolderIndex::new(&profile).unwrap();
        for n in 0..8 {
            let folder = folders.create(None, &format!("Folder {n}")).unwrap();
            folders.rename(&folder.id, &format!("Renamed {n}")).unwrap();
        }
        made.push((profile, folders));
    }
    // A profile without a folder index, and a stray file, are passed over.
    std::fs::create_dir_all(profiles.join("c".repeat(64))).unwrap();
    std::fs::write(profiles.join("notes.txt"), b"x").unwrap();
    let (healthy, damaged) = (&made[0].0, &made[1].0);
    let before = pages(healthy).len();
    // Damage the second profile: the page its head selects is gone.
    let head: serde_json::Value = serde_json::from_slice(
        &std::fs::read(damaged.join(crate::library_folders::FILE_NAME)).unwrap(),
    )
    .unwrap();
    let root = head["root"]["digest"].as_str().unwrap();
    std::fs::remove_file(
        damaged
            .join(crate::library_folders::FILE_NAME)
            .with_extension("records")
            .join(root),
    )
    .unwrap();
    let kept = pages(damaged);
    // A step removes no more than its limit; fewer than the limit ends the sweep.
    assert_eq!(sweep_replaced_folder_pages(data.path(), 5), 5);
    assert_eq!(pages(healthy).len(), before - 5);
    let removed = 5 + sweep_replaced_folder_pages(data.path(), usize::MAX);
    assert!(removed > 5);
    assert_eq!(
        pages(healthy).len(),
        before - removed,
        "only the healthy profile counts"
    );
    assert_eq!(pages(damaged), kept, "a damaged index keeps every file");
    assert_eq!(made[0].1.folders().unwrap().len(), 8);
    assert_eq!(sweep_replaced_folder_pages(data.path(), usize::MAX), 0);
    assert_eq!(
        sweep_replaced_folder_pages(&data.path().join("absent"), 9),
        0
    );
}
