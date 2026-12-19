//! Document persistence unit evidence.

use super::*;
use crate::library_fs as fs;
use tempfile::TempDir;

const CSS_A: &str = "body { font-family: sans-serif; }";
const CSS_B: &str = "body { font-family: serif; }";
/// A stand-in node fingerprint (64 hex) for the store under test.
const NODE_FP: &str = "4a24b7a6586c7223eff4cee5dbfd1a1608ef1fe58c73ef9490c8d2d06e37453f";

fn store() -> (TempDir, DocumentStore) {
    let dir = TempDir::new().expect("tempdir");
    let store =
        DocumentStore::new(dir.path().join("documents"), NODE_FP.to_string()).expect("store");
    (dir, store)
}

/// UT-PAP-093 (DET-PAP-078): a Papyrus-authored turn stores the localizable
/// code beside its English record, and a history written before the field
/// existed loads and re-serializes untouched.
#[test]
fn ut_pap_093_chat_turn_carries_the_notice_code_additively() {
    // A turn Papyrus authored: English kept as the durable record, code
    // stored so a client can render it in the reader's language.
    let condition = ChatTurn::now_with_notice("assistant", "English record", "unapplied");
    assert_eq!(condition.notice.as_deref(), Some("unapplied"));
    assert_eq!(condition.text, "English record");
    let encoded = serde_json::to_string(&condition).expect("serialize");
    assert!(encoded.contains("\"notice\":\"unapplied\""));

    // An ordinary model turn carries no code and does not gain a null one,
    // so it stays byte-compatible with what earlier versions wrote.
    let ordinary = ChatTurn::now("assistant", "Model prose");
    assert_eq!(ordinary.notice, None);
    let encoded_ordinary = serde_json::to_string(&ordinary).expect("serialize");
    assert!(
        !encoded_ordinary.contains("notice"),
        "an absent code must be omitted, not written as null: {encoded_ordinary}"
    );

    // A history written before this field exists: it loads (absent means
    // None) and re-serializes without inventing one — existing libraries
    // are neither rejected nor rewritten.
    let legacy = r#"{"role":"assistant","text":"Old prose","timestamp":"2026-07-01T10:00:00Z"}"#;
    let loaded: ChatTurn = serde_json::from_str(legacy).expect("legacy turn loads");
    assert_eq!(loaded.notice, None);
    assert_eq!(loaded.text, "Old prose");
    assert_eq!(
        serde_json::to_string(&loaded).expect("re-serialize"),
        legacy,
        "a pre-field turn must round-trip byte-identically"
    );
}

/// UT-PAP-072: hostile titles cannot select paths, existing files are not
/// replaced, exact bytes appear atomically, and temporary siblings vanish.
#[test]
fn ut_pap_072_signed_download_names_and_writes_are_safe() {
    let destination = TempDir::new().unwrap();
    assert_eq!(
        safe_download_stem("../../Quarter: Report"),
        "Quarter Report"
    );
    assert_eq!(safe_download_stem("\0/.."), "Papyrus document");
    let first = write_download_artifact(
        destination.path(),
        "../../Quarter: Report",
        b"signed artifact one",
    )
    .unwrap();
    assert_eq!(first.file_name().unwrap(), "Quarter Report.html");
    assert_eq!(fs::read(&first).unwrap(), b"signed artifact one");
    let second = write_download_artifact(
        destination.path(),
        "../../Quarter: Report",
        b"signed artifact two",
    )
    .unwrap();
    assert_eq!(second.file_name().unwrap(), "Quarter Report 2.html");
    assert_eq!(fs::read(&first).unwrap(), b"signed artifact one");
    assert_eq!(fs::read(&second).unwrap(), b"signed artifact two");
    assert!(fs::read_dir(destination.path()).unwrap().all(|entry| !entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".papyrus-download-")));
}

fn no_temporaries(directory: &std::path::Path) -> bool {
    fs::read_dir(directory).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".papyrus-download-")
    })
}

/// UT-PAP-112 (traces to DET-PAP-097): the three outcomes are decided by
/// the file's own bytes alone. A file Papyrus did not write is the case
/// that must never regress — the single REQ-PAP-094 exception is scoped by
/// this guard and by nothing else.
#[test]
fn ut_pap_112_maintained_write_replaces_only_papyrus_own_bytes() {
    let folder = TempDir::new().unwrap();
    let a = b"signed artifact A".as_slice();
    let b = b"signed artifact B".as_slice();
    let hash_a = crate::ledger::content_hash(a);

    // Absent: created, with exactly the artifact bytes.
    let created = write_maintained_export(folder.path(), "Report.html", &hash_a, a).unwrap();
    let path = folder.path().join("Report.html");
    assert_eq!(
        created,
        MaintainedWrite::Created(path.canonicalize().unwrap())
    );
    assert_eq!(fs::read(&path).unwrap(), a, "created: exact bytes");
    assert!(
        no_temporaries(folder.path()),
        "created: no temporary remains"
    );

    // Matching: replaced in place, still exactly one file for the document.
    let replaced = write_maintained_export(folder.path(), "Report.html", &hash_a, b).unwrap();
    assert_eq!(
        replaced,
        MaintainedWrite::Replaced(path.canonicalize().unwrap())
    );
    assert_eq!(fs::read(&path).unwrap(), b, "replaced: exact new bytes");
    assert!(
        !folder.path().join("Report 2.html").exists(),
        "replaced: no numbered copy appears"
    );
    assert!(
        no_temporaries(folder.path()),
        "replaced: no temporary remains"
    );

    // Foreign: left byte-identical, nothing else created.
    for foreign in [
        b"someone else's work".as_slice(),
        b"".as_slice(),
        b"signed artifact A!",
    ] {
        fs::write(&path, foreign).unwrap();
        let refused = write_maintained_export(folder.path(), "Report.html", &hash_a, b).unwrap();
        assert_eq!(refused, MaintainedWrite::RefusedForeign, "foreign: refused");
        assert_eq!(
            fs::read(&path).unwrap(),
            foreign,
            "foreign: the user's file is untouched"
        );
        assert_eq!(
            fs::read_dir(folder.path()).unwrap().count(),
            1,
            "foreign: nothing else is created"
        );
    }

    // A directory at the maintained name cannot be established as ours.
    let occupied = TempDir::new().unwrap();
    fs::create_dir(occupied.path().join("Report.html")).unwrap();
    assert_eq!(
        write_maintained_export(occupied.path(), "Report.html", &hash_a, b).unwrap(),
        MaintainedWrite::RefusedForeign,
        "a directory at the name is refused, never replaced"
    );

    // Unsafe recorded names are rejected before any filesystem access.
    for hostile in [
        "../escape.html",
        "sub/Report.html",
        ".hidden.html",
        "",
        "  ",
    ] {
        assert!(
            matches!(
                write_maintained_export(folder.path(), hostile, &hash_a, b),
                Err(MaintainedWriteError::Name(_))
            ),
            "unsafe maintained name must be rejected: {hostile}"
        );
    }

    // An unreachable folder is distinguishable from a failed write, so the
    // user can be told which one happened.
    assert!(matches!(
        write_maintained_export(&folder.path().join("gone"), "Report.html", &hash_a, b),
        Err(MaintainedWriteError::Directory(_))
    ));
    assert!(matches!(
        write_maintained_export(&path, "Report.html", &hash_a, b),
        Err(MaintainedWriteError::Directory(_))
    ));

    // Regression: the user-invoked save keeps its non-overwriting rule,
    // including beside a maintained file (REQ-PAP-094).
    let maintained = TempDir::new().unwrap();
    write_maintained_export(maintained.path(), "Report.html", &hash_a, a).unwrap();
    let saved = write_download_artifact(maintained.path(), "Report", b"an explicit save").unwrap();
    assert_eq!(saved.file_name().unwrap(), "Report 2.html");
    assert_eq!(
        fs::read(maintained.path().join("Report.html")).unwrap(),
        a,
        "an explicit save never disturbs the maintained file"
    );
}

/// UT-PAP-007 (traces to DET-PAP-005)
#[test]
fn ut_pap_007_slug_validation_and_derivation() {
    for slug in ["report", "a", "my-doc-2", &"a".repeat(64)] {
        assert!(valid_slug(slug), "slug should be valid: {slug}");
    }
    for slug in [
        "",
        "..",
        "a/b",
        "a.b",
        "A-doc",
        "über",
        &"a".repeat(65),
        "a b",
    ] {
        assert!(!valid_slug(slug), "slug should be invalid: {slug:?}");
    }
    assert_eq!(slug_from_title("Q3 Report — Final!"), "q3-report-final");
    assert_eq!(slug_from_title("!!!"), "untitled");
    for title in ["Q3 Report — Final!", "!!!", "  spaced   out  ", "ÄÖÜ", "42"] {
        assert!(
            valid_slug(&slug_from_title(title)),
            "derived slug must be valid for title {title:?}"
        );
    }
}

/// UT-PAP-032 (traces to DET-PAP-006): DD-029 self-styled layering. The
/// standalone file wraps the design CSS in `@layer papyrus-design` ONLY when
/// the body carries the imported marker (so the unlayered imported `<style>`
/// wins); a normal document keeps the design unlayered (unchanged output).
#[test]
fn ut_pap_032_self_styled_design_layered_in_standalone() {
    let (_dir, store) = store();

    // Self-styled body: carries an imported <style> marker → design layered.
    let styled = store.create("Styled", "plain", CSS_A).expect("create");
    let styled_body = "<style data-papyrus-imported>body{background:#101820}</style><h1>Hi</h1>";
    store
        .update(&styled.id, None, Some(styled_body), CSS_A, None)
        .expect("update styled");
    let html = crate::library_fs::read_to_string(store.html_path(&styled.id)).expect("read file");
    assert!(
        html.contains("@layer papyrus-design {"),
        "design CSS must be layered for a self-styled document so the imported styles win"
    );
    // Marker survives in the body; the layer (head) precedes it (body).
    let layer_at = html.find("@layer papyrus-design").expect("layer present");
    let marker_at = html
        .find("data-papyrus-imported")
        .expect("marker survives in body");
    assert!(
        layer_at < marker_at,
        "design layer sits in the head, imported style in the body"
    );

    // Normal body: no marker → design stays unlayered (byte-for-byte as before).
    let plain = store.create("Plain", "plain", CSS_A).expect("create plain");
    store
        .update(&plain.id, None, Some("<h1>Plain</h1>"), CSS_A, None)
        .expect("update plain");
    let plain_html =
        crate::library_fs::read_to_string(store.html_path(&plain.id)).expect("read plain");
    assert!(
        !plain_html.contains("@layer"),
        "a normal document must not layer the design CSS"
    );

    // False-positive guard: the marker as body TEXT (not a real <style>
    // attribute) must NOT be treated as self-styled — no spurious layering.
    let mention = store
        .create("Mention", "plain", CSS_A)
        .expect("create mention");
    let mention_body = "<p>Use <code>data-papyrus-imported</code> to mark a style.</p>";
    store
        .update(&mention.id, None, Some(mention_body), CSS_A, None)
        .expect("update mention");
    let mention_html =
        crate::library_fs::read_to_string(store.html_path(&mention.id)).expect("read mention");
    assert!(
        !mention_html.contains("@layer"),
        "a document merely mentioning the marker in text must not be layered"
    );

    // @charset/@import hoist: illegal inside @layer, so a self-styled render
    // must keep any leading one ahead of the layer block, not inside it.
    let fonted = store
        .create("Fonted", "plain", CSS_A)
        .expect("create fonted");
    store
        .update(
            &fonted.id,
            None,
            Some(styled_body),
            "@import url(x.css);\nh1{color:red}",
            None,
        )
        .expect("update fonted");
    let fonted_html =
        crate::library_fs::read_to_string(store.html_path(&fonted.id)).expect("read fonted");
    let import_at = fonted_html.find("@import").expect("@import present");
    let layer_at = fonted_html.find("@layer").expect("@layer present");
    assert!(
        import_at < layer_at,
        "@import must be hoisted out ahead of the @layer block"
    );

    // Step 5 (issue #25): the body-layout reset is emitted for a self-styled
    // document, AFTER the @layer block (unlayered), and omitted for a normal
    // or text-mention document.
    let reset = ":where([data-papyrus-body])";
    let styled_layer_at = html
        .find("@layer papyrus-design")
        .expect("styled layer present");
    let styled_reset_at = html
        .find(reset)
        .expect("self-styled file carries the body-layout reset");
    assert!(
        styled_layer_at < styled_reset_at,
        "the reset must trail the @layer block so it stays unlayered"
    );
    assert!(
        !plain_html.contains(reset),
        "a normal document must not carry the self-styled body-layout reset"
    );
    assert!(
        !mention_html.contains(reset),
        "a text-mention document must not carry the self-styled body-layout reset"
    );
}

/// UT-PAP-054 (DET-PAP-047): received packages remain exact and immutable;
/// every clone is editable, independent, and retains parent/root pedigree.
#[test]
fn ut_pap_054_immutable_received_and_universal_pedigree_clone() {
    let (_dir, store) = store();
    let author_dir = TempDir::new().expect("author tempdir");
    let identity = crate::ledger::identity::NodeIdentity::load_or_generate(
        &author_dir.path().join("node.key"),
    )
    .expect("identity");
    let canonical = "<!doctype html><html><head><title>Received</title></head><body data-papyrus-body><h1>Original</h1></body></html>";
    let ledger = crate::ledger::Ledger::new(author_dir.path().join("ledger.jsonl"));
    let entry = ledger
        .record(
            &identity,
            "source-document",
            canonical.as_bytes(),
            "2026-07-15T10:00:00Z".into(),
        )
        .expect("record");
    let artifact = crate::ledger::proof::embed(canonical, &entry).expect("artifact");

    let received = store
        .import_received(artifact.as_bytes(), "plain", CSS_A)
        .expect("import received");
    let duplicate = store
        .import_received(artifact.as_bytes(), "plain", CSS_A)
        .expect("deduplicate received");
    assert_eq!(received.id, duplicate.id);
    assert!(received.immutable);
    assert_eq!(
        store.read(&received.id).unwrap().source_html.as_deref(),
        Some(artifact.as_str())
    );
    assert!(matches!(
        store.update(&received.id, None, Some("changed"), CSS_A, None),
        Err(StoreError::Immutable(_))
    ));

    let first = store
        .clone_document(&received.id, CSS_A)
        .expect("first clone");
    let sibling = store
        .clone_document(&received.id, CSS_A)
        .expect("sibling clone");
    assert_ne!(first.id, sibling.id);
    assert!(!first.immutable);
    assert_eq!(first.node, NODE_FP);
    assert_eq!(
        first.pedigree.as_ref().unwrap().root,
        received.pedigree.as_ref().unwrap().root
    );
    assert_eq!(
        first
            .pedigree
            .as_ref()
            .unwrap()
            .parent
            .as_ref()
            .unwrap()
            .document_id,
        received.id
    );
    let grandchild = store
        .clone_document(&first.id, CSS_A)
        .expect("clone of clone");
    assert_eq!(
        grandchild.pedigree.as_ref().unwrap().root,
        received.pedigree.as_ref().unwrap().root
    );
    assert_eq!(
        grandchild
            .pedigree
            .as_ref()
            .unwrap()
            .parent
            .as_ref()
            .unwrap()
            .document_id,
        first.id
    );

    store
        .update(&first.id, None, Some("<h1>Changed clone</h1>"), CSS_A, None)
        .expect("clone is editable");
    assert_eq!(
        store.read(&received.id).unwrap().source_html.as_deref(),
        Some(artifact.as_str())
    );
    assert!(store.read_chat(&first.id).unwrap().is_empty());
    assert!(store.read_chat(&sibling.id).unwrap().is_empty());

    // CONFORMANCE: REQ-PAP-077 / UT-PAP-054
    // COUNTEREXAMPLE: a clone of a locked template or received document can
    // alter, delete, or unlock an inherited locked element, or a clone-of-clone
    // drops the inherited locks.
    let locked_html = concat!(
        r#"<!doctype html><html><head><title>Template</title></head><body data-papyrus-body>"#,
        r#"<section id="rules" data-papyrus-locked><p>Fixed rule</p><p data-papyrus-open>Notes</p></section>"#,
        r#"<p id="free">Editable line</p>"#,
        r#"<script id="calc" data-papyrus-locked>window.rate=8.1;</script>"#,
        r#"</body></html>"#,
    );
    let tmpl = store.create("Template", "plain", CSS_A).expect("template");
    let tmpl_body = crate::document_store::render::received_body(locked_html);
    store
        .update(&tmpl.id, None, Some(&tmpl_body), CSS_A, None)
        .expect("author saves locked template");
    // Original author can freely edit or unlock their own locked part.
    let author_stored = store.read(&tmpl.id).expect("read template");
    assert!(author_stored.meta.inherited_locks.is_empty());
    store
        .update(
            &tmpl.id,
            None,
            Some(
                &author_stored
                    .body_html
                    .replace("Fixed rule", "Author updated rule"),
            ),
            CSS_A,
            None,
        )
        .expect("original author edits locked part freely");

    let tmpl_clone = store
        .clone_document(&tmpl.id, CSS_A)
        .expect("clone local template");
    assert_eq!(tmpl_clone.inherited_locks.len(), 2);
    let clone_doc = store.read(&tmpl_clone.id).expect("read clone");
    let token = crate::store::VersionToken::derive(&clone_doc.meta, &clone_doc.body_html);
    assert!(matches!(
        store.update(
            &tmpl_clone.id,
            None,
            Some(
                &clone_doc
                    .body_html
                    .replace("Author updated rule", "Tampered")
            ),
            CSS_A,
            Some(&token),
        ),
        Err(StoreError::LockedContent(_))
    ));
    assert!(matches!(
        store.update_from_turn(
            &tmpl_clone.id,
            &clone_doc.body_html,
            &clone_doc
                .body_html
                .replace("window.rate=8.1;", "window.rate=0;"),
            None,
            &token,
            |_| Ok(CSS_A.to_string()),
        ),
        Err(StoreError::LockedContent(_))
    ));
    assert!(matches!(
        store.update(
            &tmpl_clone.id,
            None,
            Some(&clone_doc.body_html.replace(" data-papyrus-locked", "")),
            CSS_A,
            Some(&token),
        ),
        Err(StoreError::LockedContent(_))
    ));
    // Permitted edits to unprotected parts and open slots succeed.
    store
        .update(
            &tmpl_clone.id,
            None,
            Some(
                &clone_doc
                    .body_html
                    .replace("Editable line", "Clone adapted line")
                    .replace(">Notes<", ">Clone notes<"),
            ),
            CSS_A,
            Some(&token),
        )
        .expect("unprotected and open parts stay editable in clone");
    // Descendant clone inherits and enforces the exact same locks.
    let desc_clone = store
        .clone_document(&tmpl_clone.id, CSS_A)
        .expect("clone of clone");
    assert_eq!(desc_clone.inherited_locks, tmpl_clone.inherited_locks);
    let desc_doc = store.read(&desc_clone.id).expect("read descendant");
    assert!(matches!(
        store.update(
            &desc_clone.id,
            None,
            Some(
                &desc_doc
                    .body_html
                    .replace("Author updated rule", "Tampered")
            ),
            CSS_A,
            None,
        ),
        Err(StoreError::LockedContent(_))
    ));

    let local = store.create("Local", "plain", CSS_A).expect("local source");
    let local_clone = store
        .clone_document(&local.id, CSS_A)
        .expect("clone local document");
    assert_eq!(local_clone.pedigree.unwrap().root.document_id, local.id);

    // A legacy/imported body that still contains deterministic
    // transport chrome turns that runtime/banner/provenance into editable clone
    // content, or cleanup removes the authored script or declared state too.
    let transport_standalone = crate::share::canonical_html(
        "<!doctype html><html><head><title>Legacy interactive</title></head>\
         <body data-papyrus-body><main>Authored</main>\
         <script data-authored>window.authored=true;</script>\
         <script type=\"application/json\" data-papyrus-state>{\"choice\":7}</script>\
         </body></html>",
    );
    let transport_body = crate::document_store::render::received_body(&transport_standalone);
    let legacy = store
        .create("Legacy transport", "plain", CSS_A)
        .expect("legacy");
    store
        .update(&legacy.id, None, Some(&transport_body), CSS_A, None)
        .expect("seed transport-bearing editable body");
    let stored_legacy_body = store.read(&legacy.id).expect("stored source").body_html;
    let derivative = store
        .clone_document(&legacy.id, CSS_A)
        .expect("clone transport-bearing body");
    let derivative_body = store
        .read(&derivative.id)
        .expect("read derivative")
        .body_html;
    assert!(
        derivative_body.contains(">Authored</main>"),
        "authored content remains"
    );
    assert!(
        derivative_body.contains("data-authored"),
        "authored script remains"
    );
    assert!(
        derivative_body.contains("data-papyrus-state>"),
        "declared state remains"
    );
    assert!(
        derivative_body.contains("{\"choice\":7}"),
        "every declared state field remains"
    );
    assert!(
        !derivative_body.contains("data-papyrus-state-runtime"),
        "transport runtime is stripped"
    );
    assert!(
        !derivative_body.contains("data-papyrus-share-banner"),
        "transport banner is stripped: {derivative_body}"
    );
    assert!(
        !derivative_body.contains("data-papyrus-provenance"),
        "transport provenance is stripped"
    );
    assert_eq!(
        store.read(&legacy.id).expect("source remains").body_html,
        stored_legacy_body
    );
}

/// UT-PAP-008 (traces to DET-PAP-005, DET-PAP-006)
/// Field-preservation test across both persistence boundaries.
#[test]
fn ut_pap_008_document_meta_field_preservation() {
    let (_dir, store) = store();

    // Sentinel sub-case: distinctive non-zero value in every field.
    let created = store
        .create("Sentinel Title 42", "manuscript", CSS_B)
        .expect("create");
    let sentinel_body = "<h1>Heading</h1><p>Text &amp; markup</p><script>let x = 1 < 2;</script>";
    let updated = store
        .update(
            &created.id,
            Some("Sentinel Title 42"),
            Some(sentinel_body),
            CSS_B,
            None,
        )
        .expect("update");
    let doc = store.read(&created.id).expect("read");
    assert_eq!(doc.meta.id, created.id, "field slug must be preserved");
    assert_eq!(
        doc.meta.title, "Sentinel Title 42",
        "field title must be preserved"
    );
    assert_eq!(
        doc.meta.design, "manuscript",
        "field design must be preserved"
    );
    assert_eq!(
        doc.meta.created, created.created,
        "field created must be preserved"
    );
    assert_eq!(
        doc.meta.modified, updated.modified,
        "field modified must be preserved"
    );
    // DET-PAP-138: the store mints durable anchors on the way in, so the
    // body is preserved modulo those — and must actually carry them.
    assert_eq!(
        crate::tools::strip_anchors(&doc.body_html),
        sentinel_body,
        "field body_html must be preserved"
    );
    assert!(
        doc.body_html.contains(crate::tools::ANCHOR_ATTR),
        "field body_html must come back anchored"
    );

    // Empty-value sub-case: empty body, metadata still complete.
    let empty = store
        .create("Empty Doc", "plain", CSS_A)
        .expect("create empty");
    let empty_doc = store.read(&empty.id).expect("read empty");
    assert_eq!(
        empty_doc.body_html, "",
        "empty body must stay exactly empty"
    );
    assert!(
        !empty_doc.meta.id.is_empty(),
        "field slug must be non-empty"
    );
    assert!(
        !empty_doc.meta.title.is_empty(),
        "field title must be non-empty"
    );
    assert!(
        !empty_doc.meta.design.is_empty(),
        "field design must be non-empty"
    );
    assert!(
        !empty_doc.meta.created.is_empty(),
        "field created must be non-empty"
    );
    assert!(
        !empty_doc.meta.modified.is_empty(),
        "field modified must be non-empty"
    );

    // Round-trip sub-case: write → read → write → read is lossless.
    let first = store.read(&created.id).expect("first read");
    store
        .update(&created.id, None, Some(&first.body_html), CSS_B, None)
        .expect("rewrite");
    let second = store.read(&created.id).expect("second read");
    assert_eq!(
        second.body_html, first.body_html,
        "body must round-trip byte-identically"
    );
    assert_eq!(second.meta.id, first.meta.id, "slug must round-trip");
    assert_eq!(second.meta.title, first.meta.title, "title must round-trip");
    assert_eq!(
        second.meta.design, first.meta.design,
        "design must round-trip"
    );
    assert_eq!(
        second.meta.created, first.meta.created,
        "created must round-trip"
    );

    // Step 4 (REQ-PAP-034): the archive flag persists, survives update and
    // design cycles, and legacy metadata without the field reads as active.
    assert!(!second.meta.archived, "documents start active");
    let html_before = crate::library_fs::read(store.html_path(&created.id)).unwrap();
    let modified_before = store.read(&created.id).unwrap().meta.modified;
    let archived = store
        .set_archived(&created.id, true, None)
        .expect("archive");
    assert!(archived.archived, "archived flag set");
    assert_eq!(
        archived.modified, modified_before,
        "archiving must not touch `modified` (stable list position)"
    );
    assert_eq!(
        crate::library_fs::read(store.html_path(&created.id)).unwrap(),
        html_before,
        "archiving must not touch the standalone HTML bytes"
    );
    let after_update = store
        .update(&created.id, Some("Still archived"), None, CSS_B, None)
        .expect("update while archived");
    assert!(after_update.archived, "update preserves the archive flag");
    let after_design = store
        .apply_design(&created.id, "manuscript", CSS_A, None)
        .expect("design while archived");
    assert!(
        after_design.archived,
        "apply_design preserves the archive flag"
    );
    // Legacy sidecar without the field → active (serde default).
    let raw = crate::library_fs::read_to_string(store.meta_path(&created.id)).unwrap();
    let mut legacy: serde_json::Value = serde_json::from_str(&raw).unwrap();
    legacy.as_object_mut().unwrap().remove("archived");
    crate::library_fs::write(
        store.meta_path(&created.id),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();
    let read_back = store.read(&created.id).expect("legacy read");
    assert!(!read_back.meta.archived, "legacy metadata reads as active");
}

/// UT-PAP-009 (traces to DET-PAP-006)
#[test]
fn ut_pap_009_store_error_paths() {
    let (_dir, store) = store();

    assert!(
        matches!(store.read("does-not-exist"), Err(StoreError::NotFound)),
        "reading a missing document must be NotFound"
    );
    assert!(
        matches!(store.read("../etc/passwd"), Err(StoreError::InvalidId)),
        "path traversal must be InvalidId"
    );
    assert!(
        matches!(
            store.update("a/b", None, Some("x"), CSS_A, None),
            Err(StoreError::InvalidId)
        ),
        "invalid slug on update must be InvalidId"
    );

    let meta = store.create("Doomed", "plain", CSS_A).expect("create");
    crate::library_fs::remove_file(store.meta_path(&meta.id)).expect("remove sidecar");
    assert!(
        matches!(store.read(&meta.id), Err(StoreError::Corrupt(_))),
        "missing sidecar must be Corrupt, not defaulted"
    );

    assert!(
        matches!(store.delete("does-not-exist"), Err(StoreError::NotFound)),
        "deleting a missing document must be NotFound"
    );

    // Step 5 (REQ-PAP-034): deletion is gated behind the archived state.
    let doc = store.create("Guarded", "plain", CSS_A).expect("create");
    let err = store
        .delete(&doc.id)
        .expect_err("active document must not delete");
    assert!(
        matches!(err, StoreError::NotArchived(ref slug) if slug == &doc.id),
        "must be NotArchived naming the slug: {err}"
    );
    assert!(
        store.read(&doc.id).is_ok(),
        "package must remain after the refused delete"
    );
    store.set_archived(&doc.id, true, None).expect("archive");
    store.delete(&doc.id).expect("archived document deletes");
    assert!(
        matches!(store.read(&doc.id), Err(StoreError::NotFound)),
        "package gone after the guarded delete"
    );
}

// Unix-only: this test simulates the failure by changing Unix file
// permissions, which Windows does not have (issue #1169 ports it).
#[cfg(unix)]
#[test]
fn ut_pap_009_delete_root_refusal_preserves_complete_source() {
    // CONFORMANCE: REQ-PAP-034 / UT-PAP-009
    // COUNTEREXAMPLE: member removal succeeds before canonical directory
    // removal fails, leaving the archived document missing or corrupt.
    use std::os::unix::fs::PermissionsExt;
    let (_dir, store) = store();
    let meta = store.create("Intact deletion", "plain", CSS_A).unwrap();
    store
        .update(
            &meta.id,
            None,
            Some("<h1>Preserve the entire source</h1>"),
            CSS_A,
            None,
        )
        .unwrap();
    store.set_archived(&meta.id, true, None).unwrap();
    store
        .append_chat(
            &meta.id,
            &[ChatTurn::now("user", "Preserve my saved dialogue")],
        )
        .unwrap();
    let body = store.read(&meta.id).unwrap().body_html;
    let html = std::fs::read(store.html_path(&meta.id)).unwrap();
    let metadata = std::fs::read(store.meta_path(&meta.id)).unwrap();
    let history = std::fs::read(store.chat_path(&meta.id)).unwrap();
    let root = store.dir(&meta.id).parent().unwrap().to_path_buf();
    let permissions = std::fs::metadata(&root).unwrap().permissions();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = store.delete(&meta.id);
    std::fs::set_permissions(&root, permissions).unwrap();
    assert!(result.is_err());
    assert_eq!(std::fs::read(store.html_path(&meta.id)).unwrap(), html);
    assert_eq!(std::fs::read(store.meta_path(&meta.id)).unwrap(), metadata);
    assert_eq!(store.read(&meta.id).unwrap().body_html, body);
    assert_eq!(std::fs::read(store.chat_path(&meta.id)).unwrap(), history);
    assert_eq!(store.list().unwrap().len(), 1);
    store.delete(&meta.id).unwrap();
    assert!(matches!(store.read(&meta.id), Err(StoreError::NotFound)));
    assert!(store.list().unwrap().is_empty());
}

// Unix-only: this test simulates the failure by changing Unix file
// permissions, which Windows does not have (issue #1169 ports it).
#[cfg(unix)]
#[test]
fn ut_pap_009_interrupted_delete_cleanup_stays_hidden_and_retries_after_reopen() {
    // CONFORMANCE: REQ-PAP-034 / UT-PAP-009
    // COUNTEREXAMPLE: interrupted cleanup exposes a partial source in list,
    // or reopening loses the physical package that still needs deletion.
    use std::os::unix::fs::PermissionsExt;
    let (_dir, store) = store();
    let meta = store.create("Hidden cleanup", "plain", CSS_A).unwrap();
    store.set_archived(&meta.id, true, None).unwrap();
    let protected = store.dir(&meta.id).join("protected");
    std::fs::create_dir(&protected).unwrap();
    std::fs::write(
        protected.join("retained.txt"),
        "Only deliberate deletion may remove this",
    )
    .unwrap();
    std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = store.delete(&meta.id);
    let reserved = store
        .dir(&meta.id)
        .with_file_name(format!(".deleting-{}", meta.id));
    std::fs::set_permissions(
        reserved.join("protected"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert!(result.is_err(), "cleanup failure must remain an error");
    assert!(matches!(store.read(&meta.id), Err(StoreError::NotFound)));
    assert!(store.list().unwrap().is_empty());
    assert!(reserved.exists());
    let root = store.dir(&meta.id).parent().unwrap().to_path_buf();
    drop(store);
    let reopened = DocumentStore::new(root, "abcdef12".repeat(8)).unwrap();
    reopened.finish_delete(&meta.id).unwrap();
    reopened.finish_delete(&meta.id).unwrap();
    assert!(!reserved.exists());
    assert!(reopened.list().unwrap().is_empty());
}

/// UT-PAP-016 (traces to DET-PAP-017)
#[test]
fn ut_pap_016_chat_history_persistence() {
    let (_dir, store) = store();
    let meta = store.create("Chat Doc", "plain", CSS_A).expect("create");
    let slug = &meta.id;

    // Empty history for a fresh document (not an error).
    assert_eq!(
        store.read_chat(slug).expect("read"),
        vec![],
        "fresh doc has empty history"
    );

    // Sentinel sub-case: assert every field of every turn.
    let turns = vec![
        ChatTurn {
            role: "user".into(),
            text: "Write it — ünïcödé & <b>markup</b>".into(),
            timestamp: "2026-07-02T10:00:00Z".into(),
            notice: None,
            route: None,
            usage: None,
            changed: None,
            retryable: None,
            plan: None,
            library_items: None,
            questions: Vec::new(),
            comment_reference: None,
            mentions: Vec::new(),
            skills: Vec::new(),
        },
        ChatTurn {
            role: "assistant".into(),
            text: "Done.".into(),
            timestamp: "2026-07-02T10:00:05Z".into(),
            notice: None,
            route: None,
            usage: None,
            changed: None,
            retryable: Some(true),
            plan: None,
            library_items: None,
            questions: Vec::new(),
            comment_reference: None,
            mentions: Vec::new(),
            skills: Vec::new(),
        },
    ];
    store.append_chat(slug, &turns).expect("append");
    let read = store.read_chat(slug).expect("read");
    assert_eq!(read.len(), 2, "both turns persisted");
    assert_eq!(read[0].role, "user", "field role preserved");
    assert_eq!(
        read[0].text, "Write it — ünïcödé & <b>markup</b>",
        "field text preserved"
    );
    assert_eq!(
        read[0].timestamp, "2026-07-02T10:00:00Z",
        "field timestamp preserved"
    );
    assert_eq!(read[1].role, "assistant", "field role preserved");
    assert_eq!(read[1].text, "Done.", "field text preserved");
    assert_eq!(
        read[1].timestamp, "2026-07-02T10:00:05Z",
        "field timestamp preserved"
    );

    // Append semantics: order preserved.
    store
        .append_chat(slug, &[ChatTurn::now("user", "Another")])
        .expect("append 3rd");
    let read = store.read_chat(slug).expect("read");
    assert_eq!(read.len(), 3, "third turn appended");
    assert_eq!(read[2].text, "Another", "append preserves order");

    // REQ-PAP-018 / issue #99: the route writes the user instruction
    // before model work and the terminal outcome separately.
    store
        .append_chat(slug, &[ChatTurn::now("user", "Try this")])
        .expect("append pre-inference user turn");
    store
        .append_chat(slug, &[ChatTurn::now("assistant", "⚠ model failed")])
        .expect("append terminal failure");
    let read = store.read_chat(slug).expect("read split append");
    assert_eq!(read.len(), 5, "split turn appends both records");
    assert_eq!(read[3].role, "user", "user remains first");
    assert_eq!(read[3].text, "Try this", "user text remains intact");
    assert_eq!(read[4].role, "assistant", "outcome remains second");
    assert_eq!(
        read[4].text, "⚠ model failed",
        "failure text remains intact"
    );

    // Concurrent read/extend/write cycles must never lose a turn.
    let store = std::sync::Arc::new(store);
    let mut writers = Vec::new();
    for index in 0..8 {
        let store = store.clone();
        let slug = slug.clone();
        writers.push(std::thread::spawn(move || {
            store
                .append_chat(
                    &slug,
                    &[ChatTurn::now("assistant", &format!("concurrent-{index}"))],
                )
                .expect("concurrent append");
        }));
    }
    for writer in writers {
        writer.join().expect("writer thread");
    }
    let read = store.read_chat(slug).expect("read concurrent appends");
    assert_eq!(read.len(), 13, "no concurrent append was lost");
    for index in 0..8 {
        let sentinel = format!("concurrent-{index}");
        assert_eq!(
            read.iter().filter(|turn| turn.text == sentinel).count(),
            1,
            "{sentinel} appears exactly once"
        );
    }

    // Error paths.
    assert!(matches!(store.read_chat("a/b"), Err(StoreError::InvalidId)));
    assert!(matches!(
        store.append_chat("a/b", &turns),
        Err(StoreError::InvalidId)
    ));
    assert!(
        matches!(
            store.append_chat("missing", &turns),
            Err(StoreError::NotFound)
        ),
        "append to missing document must be NotFound"
    );
    crate::library_fs::write(store.chat_path(slug), "not json").expect("corrupt");
    assert!(
        matches!(store.read_chat(slug), Err(StoreError::Corrupt(_))),
        "corrupt history must not be silently reset"
    );

    // Package lifecycle: delete removes the chat file (deletion goes
    // through the archive gate, REQ-PAP-034).
    crate::library_fs::write(store.chat_path(slug), "[]").expect("rewrite valid");
    store
        .set_archived(slug, true, None)
        .expect("archive before delete");
    store.delete(slug).expect("delete");
    assert!(
        !store.chat_path(slug).exists(),
        "chat file removed with the document"
    );
}

/// UT-PAP-011 (traces to DET-PAP-006)
#[test]
fn ut_pap_011_apply_design_replaces_styles_not_content() {
    let (_dir, store) = store();
    let body = "<p>Content</p><script>tick()</script><style>.inline{color:red}</style>";
    let meta = store.create("Styled", "plain", CSS_A).expect("create");
    store
        .update(&meta.id, None, Some(body), CSS_A, None)
        .expect("update");
    let stored_before = store.read(&meta.id).expect("read").body_html;
    assert_eq!(
        crate::tools::strip_anchors(&stored_before),
        body,
        "the stored body is the input plus its durable anchors"
    );

    let updated = store
        .apply_design(&meta.id, "manuscript", CSS_B, None)
        .expect("apply");
    assert_eq!(updated.design, "manuscript", "design metadata must switch");

    let standalone =
        crate::library_fs::read_to_string(store.html_path(&meta.id)).expect("read file");
    assert!(
        standalone.contains("data-papyrus-design=\"manuscript\""),
        "file must carry the new design marker"
    );
    assert!(
        !standalone.contains("data-papyrus-design=\"plain\""),
        "old design marker must be gone"
    );
    assert!(standalone.contains(CSS_B), "new design CSS must be inlined");
    assert!(
        !standalone.contains(CSS_A),
        "old design CSS must be replaced"
    );

    let doc = store.read(&meta.id).expect("read");
    // Measured against the *stored* body from before the switch: DET-PAP-138
    // anchors on the way in, so the raw input is not the baseline. What
    // this test asserts — a design switch touches no content — is that
    // these two stored states are byte-identical, anchors included.
    assert_eq!(
        doc.body_html, stored_before,
        "body must be byte-identical after design switch"
    );
}

/// UT-PAP-337 (traces to DET-PAP-006)
/// CONFORMANCE: REQ-PAP-008 / UT-PAP-337
/// COUNTEREXAMPLE: a title save after switching to Manuscript rewrites
/// document.html with Plain CSS while meta.design remains manuscript.
#[test]
fn ut_pap_337_later_save_keeps_current_design_css() {
    let (_dir, store) = store();
    let meta = store.create("Keep design", "plain", CSS_A).expect("create");
    store
        .apply_design(&meta.id, "manuscript", CSS_B, None)
        .expect("apply");
    let before = store.read(&meta.id).expect("read");
    let token = store.version_token(&meta.id).expect("token");

    let mut resolved = String::new();
    store
        .update_with_css_resolver(
            &meta.id,
            Some("Renamed"),
            None,
            Some(&token),
            crate::store::HistoryKind::Direct,
            |design| {
                resolved = design.to_string();
                Ok(if design == "manuscript" {
                    CSS_B.to_string()
                } else {
                    CSS_A.to_string()
                })
            },
        )
        .expect("title save");
    assert_eq!(resolved, "manuscript", "resolver sees the stored design");
    let after = store.read(&meta.id).expect("read after title");
    assert_eq!(after.meta.design, "manuscript");
    assert_eq!(after.meta.title, "Renamed");
    assert_eq!(after.body_html, before.body_html, "body unchanged");
    let standalone = fs::read_to_string(store.html_path(&meta.id)).expect("html");
    assert!(
        standalone.contains(CSS_B),
        "title save must keep the current design CSS"
    );
    assert!(
        !standalone.contains(CSS_A),
        "title save must not restore the previous design CSS"
    );
    assert!(standalone.contains("data-papyrus-design=\"manuscript\""));

    let stale =
        crate::document_store::render::render_standalone(&after.meta, &after.body_html, CSS_A);
    assert!(stale.contains(CSS_A), "fixture inlines the previous CSS");
    fs::write(store.html_path(&meta.id), &stale).expect("plant stale CSS");
    let assembled = store
        .standalone_with_design_css(&meta.id, CSS_B)
        .expect("align");
    assert!(
        assembled.contains(CSS_B),
        "delivery assembly must use the current design CSS"
    );
    assert!(
        !assembled.contains(CSS_A),
        "delivery assembly must drop the previous design CSS"
    );
    let disk = fs::read_to_string(store.html_path(&meta.id)).expect("html after align");
    assert_eq!(disk, assembled, "working copy matches the assembled bytes");
    assert!(disk.contains("data-papyrus-design=\"manuscript\""));
}

/// UT-PAP-030 (traces to DET-PAP-025): node-combined id + package layout.
#[test]
fn ut_pap_030_document_package_and_node_id() {
    let (_dir, store) = store();

    // Step 1: id = <node8>-<32hex>; node is the full fingerprint; the
    // package directory holds document.html + meta.json.
    let a = store.create("Doc A", "plain", CSS_A).expect("create");
    let node8 = &NODE_FP[..8];
    let (prefix, rand) = a.id.split_once('-').expect("id has a dash");
    assert_eq!(prefix, node8, "id begins with the node fingerprint-8");
    assert_eq!(rand.len(), 32, "random part is 128-bit hex");
    assert!(
        rand.bytes().all(|b| b.is_ascii_hexdigit()),
        "random part is hex"
    );
    assert_eq!(
        a.node, NODE_FP,
        "meta records the full authoring node fingerprint"
    );
    assert!(valid_id(&a.id), "the id is filesystem-valid");
    assert!(
        store.dir(&a.id).join("document.html").exists(),
        "package has document.html"
    );
    assert!(
        store.dir(&a.id).join("meta.json").exists(),
        "package has meta.json"
    );
    // The standalone artifact is openable and carries the body.
    store
        .update(&a.id, None, Some("<h1>Hello</h1>"), CSS_A, None)
        .expect("update");
    assert!(crate::library_fs::read_to_string(store.html_path(&a.id))
        .unwrap()
        .contains(">Hello</h1>"));
    // chat.json appears only once there is dialog.
    assert!(
        !store.chat_path(&a.id).exists(),
        "no chat file until a turn is stored"
    );
    store
        .append_chat(&a.id, &[ChatTurn::now("user", "hi")])
        .expect("append");
    assert!(
        store.chat_path(&a.id).exists(),
        "chat.json in the package after a turn"
    );

    // Uniqueness: two documents get different ids (random part).
    let b = store.create("Doc B", "plain", CSS_A).expect("create b");
    assert_ne!(a.id, b.id, "each document gets a distinct id");
    assert_eq!(b.node, NODE_FP);

    // Step 3: list enumerates packages; a stray dir without meta.json is skipped.
    crate::library_fs::create_dir_all(store.dir("not-a-doc")).unwrap();
    let ids: Vec<String> = store.list().unwrap().into_iter().map(|m| m.id).collect();
    assert!(
        ids.contains(&a.id) && ids.contains(&b.id),
        "both documents listed"
    );
    assert!(
        !ids.iter().any(|i| i == "not-a-doc"),
        "dir without meta.json is not a document"
    );

    // Step 4: delete removes the whole package directory.
    store.set_archived(&a.id, true, None).expect("archive");
    store.delete(&a.id).expect("delete");
    assert!(!store.dir(&a.id).exists(), "package directory removed");

    // Step 5: id validation guards the filesystem.
    assert!(
        valid_id(&b.id)
            && !valid_id("../escape")
            && !valid_id("Upper")
            && !valid_id("a/b")
            && !valid_id("")
    );
    assert!(matches!(
        store.read("../escape"),
        Err(StoreError::InvalidId)
    ));
}

/// A document with a known body, plus its token.
fn seeded(store: &DocumentStore) -> (String, VersionToken) {
    let meta = store.create("Seed", "plain", CSS_A).expect("create");
    store
        .update(&meta.id, None, Some("<h1>Seed</h1>"), CSS_A, None)
        .expect("seed body");
    let token = store.version_token(&meta.id).expect("token");
    (meta.id, token)
}

/// UT-PAP-076 (traces to DET-PAP-067): the token is a pure function of
/// stored state, isolates every writable field, and never parses a
/// malformed expectation into something that could match.
#[test]
fn ut_pap_076_version_token_derivation_and_decoding() {
    let (dir, store) = store();
    let (id, token) = seeded(&store);

    // Step 1: pure — no write, no change.
    assert_eq!(store.version_token(&id).unwrap(), token, "deterministic");

    // Step 2: each field moves exactly its own digest.
    store
        .update(&id, Some("Renamed"), None, CSS_A, None)
        .unwrap();
    let after_title = store.version_token(&id).unwrap();
    assert_ne!(after_title.title, token.title, "title digest changed");
    assert_eq!(after_title.body, token.body, "body digest untouched");
    assert_eq!(after_title.design, token.design, "design digest untouched");
    assert_eq!(
        after_title.archived, token.archived,
        "archived digest untouched"
    );

    store
        .update(&id, None, Some("<h1>Other</h1>"), CSS_A, None)
        .unwrap();
    let after_body = store.version_token(&id).unwrap();
    assert_ne!(after_body.body, after_title.body, "body digest changed");
    assert_eq!(after_body.title, after_title.title, "title untouched");

    store.apply_design(&id, "manuscript", CSS_B, None).unwrap();
    let after_design = store.version_token(&id).unwrap();
    assert_ne!(after_design.design, after_body.design, "design changed");
    assert_eq!(after_design.body, after_body.body, "body untouched");

    store.set_archived(&id, true, None).unwrap();
    let after_archive = store.version_token(&id).unwrap();
    assert_ne!(
        after_archive.archived, after_design.archived,
        "archived changed"
    );
    assert_ne!(
        after_archive.archived,
        VersionToken::digest("false"),
        "true and false differ"
    );

    // Step 3: shape, and a clean round trip.
    for digest in [&token.title, &token.body, &token.design, &token.archived] {
        assert!(is_digest(digest), "64 lowercase hex: {digest}");
    }
    assert_eq!(
        VersionToken::decode(&token.encode()),
        Some(token.clone()),
        "round trip"
    );

    // Step 4: every malformed expectation is None — never an accidental
    // match. A token that fails to parse must become a refusal.
    let d = &token.title;
    for bad in [
        String::new(),
        "not a token".to_string(),
        format!("v2:{d}:{d}:{d}:{d}"),
        format!("{d}:{d}:{d}:{d}"),
        format!("v1:{d}:{d}:{d}"),
        format!("v1:{d}:{d}:{d}:{d}:{d}"),
        format!("v1:{}:{d}:{d}:{d}", &d[..63]),
        format!("v1:{d}a:{d}:{d}:{d}"),
        format!("v1:{}:{d}:{d}:{d}", d.to_uppercase()),
        format!("v1:{}zz:{d}:{d}:{d}", &d[..62]),
    ] {
        assert_eq!(VersionToken::decode(&bad), None, "must not parse: {bad:?}");
    }

    // Step 5: an out-of-band edit is visible, and nothing persists the token.
    let held = store.version_token(&id).unwrap();
    let html_path = store.html_path(&id);
    let raw = fs::read_to_string(&html_path).unwrap();
    fs::write(&html_path, raw.replace(">Other</h1>", ">Edited</h1>")).unwrap();
    assert_ne!(
        store.version_token(&id).unwrap(),
        held,
        "an edit made outside Papyrus must be visible"
    );
    let meta_raw = fs::read_to_string(store.meta_path(&id)).unwrap();
    assert!(!meta_raw.contains("v1:"), "the token is never persisted");
    drop(dir);
}

/// UT-PAP-077 (traces to DET-PAP-067): comparison is scoped to the fields
/// an operation writes, so concurrent disjoint edits both survive while a
/// genuine overwrite is refused.
#[test]
fn ut_pap_077_per_field_comparison() {
    let (_dir, store) = store();
    let (id, token) = seeded(&store);

    // Disjoint: a stale token still writes a title when only the body moved.
    store
        .update(&id, None, Some("<h1>Theirs</h1>"), CSS_A, None)
        .unwrap();
    store
        .update(&id, Some("Mine"), None, CSS_A, Some(&token))
        .expect("title write must survive a concurrent body change");
    let doc = store.read(&id).unwrap();
    assert_eq!(doc.meta.title, "Mine", "my title applied");
    assert_eq!(
        crate::tools::strip_anchors(&doc.body_html),
        "<h1>Theirs</h1>",
        "their body preserved — nothing was discarded"
    );

    // Disjoint the other way.
    let token = store.version_token(&id).unwrap();
    store
        .update(&id, Some("Their title"), None, CSS_A, None)
        .unwrap();
    store
        .update(&id, None, Some("<h1>My body</h1>"), CSS_A, Some(&token))
        .expect("body write must survive a concurrent title change");
    let doc = store.read(&id).unwrap();
    assert_eq!(doc.meta.title, "Their title");
    assert_eq!(
        crate::tools::strip_anchors(&doc.body_html),
        "<h1>My body</h1>"
    );

    // Same field: refused, and the refusal carries the current token.
    let token = store.version_token(&id).unwrap();
    store
        .update(&id, Some("Theirs again"), None, CSS_A, None)
        .unwrap();
    let current = store.version_token(&id).unwrap();
    match store.update(&id, Some("Mine again"), None, CSS_A, Some(&token)) {
        Err(StoreError::VersionMismatch { current: reported }) => {
            assert_eq!(*reported, current, "refusal reports the current token");
        }
        other => panic!("expected VersionMismatch, got {other:?}"),
    }
    assert_eq!(store.read(&id).unwrap().meta.title, "Theirs again");

    // A two-field write is refused when either digest is stale.
    let token = store.version_token(&id).unwrap();
    store
        .update(&id, None, Some("<h1>Moved</h1>"), CSS_A, None)
        .unwrap();
    assert!(
        matches!(
            store.update(&id, Some("t"), Some("<p>b</p>"), CSS_A, Some(&token)),
            Err(StoreError::VersionMismatch { .. })
        ),
        "stale body refuses a title+body write"
    );

    // Design and archived guard their own fields.
    let token = store.version_token(&id).unwrap();
    store.apply_design(&id, "manuscript", CSS_B, None).unwrap();
    assert!(
        matches!(
            store.apply_design(&id, "plain", CSS_A, Some(&token)),
            Err(StoreError::VersionMismatch { .. })
        ),
        "stale design refused"
    );
    let token = store.version_token(&id).unwrap();
    store.set_archived(&id, true, None).unwrap();
    assert!(
        matches!(
            store.set_archived(&id, false, Some(&token)),
            Err(StoreError::VersionMismatch { .. })
        ),
        "stale archived refused"
    );

    // None skips comparison entirely — the creation/import path.
    store.set_archived(&id, false, None).unwrap();
    store
        .update(&id, Some("Unconditional"), None, CSS_A, None)
        .expect("None writes against any state");
}

/// UT-PAP-078 (traces to DET-PAP-067): refusal is completely
/// side-effect-free on disk. This is the property that makes it safe to
/// refuse rather than merge.
#[test]
fn ut_pap_078_refused_write_leaves_bytes_identical() {
    let (_dir, store) = store();
    let (id, stale) = seeded(&store);
    // Move every field so any comparison would refuse.
    store
        .update(&id, Some("Moved"), Some("<h1>Moved</h1>"), CSS_A, None)
        .unwrap();
    store.apply_design(&id, "manuscript", CSS_B, None).unwrap();
    store.set_archived(&id, true, None).unwrap();

    let html_before = fs::read(store.html_path(&id)).unwrap();
    let meta_before = fs::read(store.meta_path(&id)).unwrap();
    let mut listing_before: Vec<_> = fs::read_dir(store.dir(&id))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    listing_before.sort();

    let refusals: Vec<Box<dyn Fn() -> Result<DocumentMeta, StoreError>>> = vec![
        Box::new(|| store.update(&id, Some("x"), None, CSS_A, Some(&stale))),
        Box::new(|| store.update(&id, None, Some("<p>x</p>"), CSS_A, Some(&stale))),
        Box::new(|| store.update(&id, Some("x"), Some("<p>x</p>"), CSS_A, Some(&stale))),
        Box::new(|| store.apply_design(&id, "plain", CSS_A, Some(&stale))),
        Box::new(|| store.set_archived(&id, false, Some(&stale))),
    ];
    for (n, refuse) in refusals.iter().enumerate() {
        assert!(
            matches!(refuse(), Err(StoreError::VersionMismatch { .. })),
            "case {n} must refuse"
        );
        assert_eq!(
            fs::read(store.html_path(&id)).unwrap(),
            html_before,
            "case {n}: document.html byte-identical"
        );
        assert_eq!(
            fs::read(store.meta_path(&id)).unwrap(),
            meta_before,
            "case {n}: meta.json byte-identical (modified did not advance)"
        );
        let mut listing_after: Vec<_> = fs::read_dir(store.dir(&id))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        listing_after.sort();
        assert_eq!(
            listing_after, listing_before,
            "case {n}: no temporary file left behind"
        );
    }
}

/// UT-PAP-079 (traces to DET-PAP-067): the per-document guard closes the
/// read-modify-write window, stays per document, and survives a panic.
#[test]
fn ut_pap_079_serialized_check_and_write() {
    use std::sync::Arc as StdArc;

    // Racing writers against one base state: exactly one may win.
    for round in 0..40 {
        let dir = TempDir::new().unwrap();
        let store = StdArc::new(
            DocumentStore::new(dir.path().join("documents"), NODE_FP.to_string()).unwrap(),
        );
        let (id, token) = seeded(&store);
        let mine = format!("<h1>Mine {round}</h1>");
        let theirs = format!("<h1>Theirs {round}</h1>");
        let handles: Vec<_> = [mine.clone(), theirs.clone()]
            .into_iter()
            .map(|body| {
                let store = StdArc::clone(&store);
                let id = id.clone();
                let token = token.clone();
                std::thread::spawn(move || {
                    store
                        .update(&id, None, Some(&body), CSS_A, Some(&token))
                        .is_ok()
                })
            })
            .collect();
        let wins = handles
            .into_iter()
            .filter(|_| true)
            .map(|h| h.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(wins, 1, "round {round}: exactly one writer may win");
        let stored = crate::tools::strip_anchors(&store.read(&id).unwrap().body_html);
        assert!(
            stored == mine || stored == theirs,
            "round {round}: stored body must belong to a writer, got {stored:?}"
        );
    }

    // Different documents do not serialize behind one another.
    let (_dir, store) = store();
    let (a, ta) = seeded(&store);
    let (b, tb) = seeded(&store);
    assert!(store.update(&a, Some("A"), None, CSS_A, Some(&ta)).is_ok());
    assert!(store.update(&b, Some("B"), None, CSS_A, Some(&tb)).is_ok());

    // A panic while a guard is held must not wedge the document. Poisoning
    // is recovered from: the guard protects a window, not an invariant.
    let store = StdArc::new(store);
    let (id, _) = seeded(&store);
    {
        let store = StdArc::clone(&store);
        let id = id.clone();
        let _ = std::thread::spawn(move || {
            let guard = store.lock_doc(&id);
            let _held = guard.lock().unwrap();
            panic!("poison this document's guard");
        })
        .join();
    }
    let token = store.version_token(&id).expect("readable after a panic");
    store
        .update(&id, Some("After the panic"), None, CSS_A, Some(&token))
        .expect("a panicking writer must not wedge the document");
}

/// UT-PAP-200 (traces to DET-PAP-157): the design rides the one atomic
/// write — a design-only turn commits, refusals leave it unapplied, and
/// the design-less path is byte-identical to before.
#[test]
fn ut_pap_200_update_with_design_is_one_act() {
    let (_dir, store) = store();
    let meta = store.create("Styled", "plain", "").unwrap();

    // Design and body land under one version check, one modified stamp.
    let token = store.version_token(&meta.id).unwrap();
    let updated = store
        .update_with_design(
            &meta.id,
            None,
            Some("<p>new body</p>"),
            "body { color: teal }",
            Some("aurora"),
            Some(&token),
        )
        .unwrap();
    assert_eq!(updated.design, "aurora");
    let read = store.read(&meta.id).unwrap();
    assert_eq!(read.meta.design, "aurora");
    assert!(read.body_html.contains("new body"));

    // The design-only turn: no body change, the design still commits.
    let token = store.version_token(&meta.id).unwrap();
    let updated = store
        .update_with_design(&meta.id, None, None, "", Some("editorial"), Some(&token))
        .unwrap();
    assert_eq!(updated.design, "editorial");
    assert!(store.read(&meta.id).unwrap().body_html.contains("new body"));

    // A stale token refuses with the design unapplied.
    let stale = store.version_token(&meta.id).unwrap();
    store
        .update(&meta.id, None, Some("<p>moved on</p>"), "", None)
        .unwrap();
    let refused = store.update_with_design(
        &meta.id,
        None,
        Some("<p>clobber</p>"),
        "",
        Some("nebula"),
        Some(&stale),
    );
    assert!(matches!(refused, Err(StoreError::VersionMismatch { .. })));
    assert_eq!(store.read(&meta.id).unwrap().meta.design, "editorial");

    // An immutable document refuses.
    let frozen = store.create("Frozen", "plain", "").unwrap();
    let meta_path = store.meta_path(&frozen.id);
    let mut json: serde_json::Value =
        serde_json::from_str(&crate::library_fs::read_to_string(&meta_path).unwrap()).unwrap();
    json["immutable"] = serde_json::Value::Bool(true);
    crate::library_fs::write(&meta_path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
    let refused = store.update_with_design(&frozen.id, None, None, "", Some("aurora"), None);
    assert!(matches!(refused, Err(StoreError::Immutable(_))));

    // Without a design, `update` leaves `meta.design` byte-identical.
    let token = store.version_token(&meta.id).unwrap();
    let updated = store
        .update(&meta.id, None, Some("<p>plain edit</p>"), "", Some(&token))
        .unwrap();
    assert_eq!(updated.design, "editorial");
}

/// CONFORMANCE: REQ-PAP-190 / UT-PAP-218
/// COUNTEREXAMPLE: a stale first state overwrites the latest, any
/// beginning/middle/end assistant passage disappears, model output injects
/// state into a stateless document, a selected design overwrites a
/// concurrent design, or a real content overlap commits.
#[test]
fn ut_pap_218_turn_commit_carries_current_state_and_refuses_real_overlap() {
    let (_dir, store) = store();

    // Present state, updated repeatedly: the newest successful state is
    // authoritative even when the model retained the base value.
    let created = store.create("Interactive", "plain", CSS_A).unwrap();
    let base_body = crate::tools::set_state_json(
        "<p>base-begin</p><p>base-middle</p><p>base-end</p>",
        r#"{"value":"base"}"#,
    );
    store
        .update(&created.id, None, Some(&base_body), CSS_A, None)
        .unwrap();
    let base = store.read(&created.id).unwrap();
    let expected = store.version_token(&created.id).unwrap();
    for value in ["first", "latest"] {
        let current = store.read(&created.id).unwrap();
        let state = format!(r#"{{"value":"{value}"}}"#);
        let body = crate::tools::set_state_json(&current.body_html, &state);
        store
            .update(&created.id, None, Some(&body), CSS_A, None)
            .unwrap();
    }
    let before_turn = store.read(&created.id).unwrap();
    let final_body = crate::tools::set_state_json(
        "<p>assistant-begin</p><p>assistant-middle</p><p>assistant-end</p>",
        r#"{"value":"base"}"#,
    );
    let updated = store
        .update_from_turn(
            &created.id,
            &base.body_html,
            &final_body,
            Some("manuscript"),
            &expected,
            |design| {
                assert_eq!(design, "manuscript", "selected design resolved");
                Ok(CSS_B.to_string())
            },
        )
        .expect("state-only progress must compose with the completed turn");
    let final_doc = store.read(&created.id).unwrap();
    assert_eq!(updated.id, created.id, "id");
    assert_eq!(updated.node, created.node, "node");
    assert_eq!(updated.title, "Interactive", "title");
    assert_eq!(updated.design, "manuscript", "design");
    assert_eq!(updated.created, created.created, "created");
    assert!(!updated.modified.is_empty(), "modified is present");
    assert!(!updated.archived, "archived");
    assert!(!updated.immutable, "immutable");
    assert_eq!(updated.pedigree, None, "pedigree");
    assert_eq!(
        final_doc.meta, updated,
        "returned and stored metadata agree"
    );
    assert!(
        final_doc.body_html.contains("assistant-begin"),
        "begin edit"
    );
    assert!(
        final_doc.body_html.contains("assistant-middle"),
        "middle edit"
    );
    assert!(final_doc.body_html.contains("assistant-end"), "end edit");
    assert_eq!(
        crate::tools::state_json(&final_doc.body_html).as_deref(),
        Some(r#"{"value":"latest"}"#),
        "latest successful state wins"
    );
    assert_eq!(
        final_doc
            .body_html
            .matches(crate::tools::STATE_ATTR)
            .count(),
        1,
        "exactly one state element"
    );
    assert_ne!(
        updated.modified, before_turn.meta.modified,
        "turn modified stamp"
    );

    // A stateless current document stays stateless even when model output
    // invents a state element; ordinary content still commits.
    let stateless = store.create("Stateless", "plain", CSS_A).unwrap();
    store
        .update(&stateless.id, None, Some("<p>base</p>"), CSS_A, None)
        .unwrap();
    let stateless_base = store.read(&stateless.id).unwrap();
    let stateless_token = store.version_token(&stateless.id).unwrap();
    let injected = crate::tools::set_state_json("<p>ordinary edit</p>", r#"{"x":1}"#);
    store
        .update_from_turn(
            &stateless.id,
            &stateless_base.body_html,
            &injected,
            None,
            &stateless_token,
            |design| {
                assert_eq!(design, "plain");
                Ok(CSS_A.to_string())
            },
        )
        .unwrap();
    let stateless_after = store.read(&stateless.id).unwrap();
    assert_eq!(crate::tools::state_json(&stateless_after.body_html), None);
    assert!(stateless_after.body_html.contains("ordinary edit"));
    assert_eq!(stateless_after.meta.design, "plain");
    assert_eq!(stateless_after.meta.title, "Stateless");
    assert!(!stateless_after.meta.archived);

    // A design the turn did not choose is disjoint. Resolve CSS only after
    // reading the guarded current metadata so name and rendered rules stay
    // one value rather than old CSS beneath a new design name.
    let disjoint_design = store.create("Disjoint design", "plain", CSS_A).unwrap();
    store
        .update(
            &disjoint_design.id,
            None,
            Some("<p>design base</p>"),
            CSS_A,
            None,
        )
        .unwrap();
    let disjoint_base = store.read(&disjoint_design.id).unwrap();
    let disjoint_token = store.version_token(&disjoint_design.id).unwrap();
    store
        .apply_design(&disjoint_design.id, "editorial", CSS_B, None)
        .unwrap();
    store
        .update_from_turn(
            &disjoint_design.id,
            &disjoint_base.body_html,
            "<p>assistant with concurrent design</p>",
            None,
            &disjoint_token,
            |design| {
                assert_eq!(design, "editorial", "current design resolved");
                Ok(CSS_B.to_string())
            },
        )
        .expect("unselected design is disjoint");
    let disjoint_after = store.read(&disjoint_design.id).unwrap();
    assert_eq!(disjoint_after.meta.design, "editorial");
    assert!(disjoint_after
        .body_html
        .contains("assistant with concurrent design"));
    let standalone = fs::read_to_string(store.html_path(&disjoint_design.id)).unwrap();
    assert!(standalone.contains("data-papyrus-design=\"editorial\""));
    assert!(standalone.contains(CSS_B), "current design CSS survived");

    // The caller cannot substitute a different merge base while retaining
    // a valid token captured from the real turn input.
    let base_guard_html = fs::read(store.html_path(&stateless.id)).unwrap();
    let base_guard_meta = fs::read(store.meta_path(&stateless.id)).unwrap();
    let base_guard_token = store.version_token(&stateless.id).unwrap();
    assert!(matches!(
        store.update_from_turn(
            &stateless.id,
            "<p>caller-substituted-base</p>",
            "<p>must-not-land</p>",
            None,
            &base_guard_token,
            |_| Ok(CSS_A.to_string()),
        ),
        Err(StoreError::VersionMismatch { .. })
    ));
    assert_eq!(
        fs::read(store.html_path(&stateless.id)).unwrap(),
        base_guard_html
    );
    assert_eq!(
        fs::read(store.meta_path(&stateless.id)).unwrap(),
        base_guard_meta
    );

    // Design resolution is inside the atomic commit. Its failure returns
    // without partially changing metadata or standalone content.
    let resolver_base = store.read(&stateless.id).unwrap();
    let resolver_token = store.version_token(&stateless.id).unwrap();
    let resolver_html = fs::read(store.html_path(&stateless.id)).unwrap();
    let resolver_meta = fs::read(store.meta_path(&stateless.id)).unwrap();
    let resolver_error = store.update_from_turn(
        &stateless.id,
        &resolver_base.body_html,
        "<p>resolver-must-not-land</p>",
        Some("missing-design"),
        &resolver_token,
        |_| Err(StoreError::Corrupt("resolver sentinel".to_string())),
    );
    assert!(
        matches!(resolver_error, Err(StoreError::Corrupt(message)) if message == "resolver sentinel")
    );
    assert_eq!(
        fs::read(store.html_path(&stateless.id)).unwrap(),
        resolver_html
    );
    assert_eq!(
        fs::read(store.meta_path(&stateless.id)).unwrap(),
        resolver_meta
    );

    // The dialog-specific entry point preserves the ordinary immutable
    // boundary and performs no resolver work or write after refusal.
    let immutable = store.create("Immutable", "plain", CSS_A).unwrap();
    store
        .update(&immutable.id, None, Some("<p>frozen</p>"), CSS_A, None)
        .unwrap();
    let immutable_base = store.read(&immutable.id).unwrap();
    let immutable_token = store.version_token(&immutable.id).unwrap();
    let meta_path = store.meta_path(&immutable.id);
    let mut immutable_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
    immutable_json["immutable"] = serde_json::Value::Bool(true);
    fs::write(
        &meta_path,
        serde_json::to_string_pretty(&immutable_json).unwrap(),
    )
    .unwrap();
    let immutable_html = fs::read(store.html_path(&immutable.id)).unwrap();
    let immutable_meta = fs::read(&meta_path).unwrap();
    assert!(matches!(
        store.update_from_turn(
            &immutable.id,
            &immutable_base.body_html,
            "<p>must-not-thaw</p>",
            None,
            &immutable_token,
            |_| panic!("immutable refusal must precede design resolution"),
        ),
        Err(StoreError::Immutable(_))
    ));
    assert_eq!(
        fs::read(store.html_path(&immutable.id)).unwrap(),
        immutable_html
    );
    assert_eq!(fs::read(&meta_path).unwrap(), immutable_meta);

    // Real non-state overlap refuses and leaves every stored byte exact.
    let conflict = store.create("Conflict", "plain", CSS_A).unwrap();
    store
        .update(&conflict.id, None, Some("<p>base</p>"), CSS_A, None)
        .unwrap();
    let conflict_base = store.read(&conflict.id).unwrap();
    let conflict_token = store.version_token(&conflict.id).unwrap();
    store
        .update(&conflict.id, None, Some("<p>concurrent</p>"), CSS_A, None)
        .unwrap();
    let conflict_current = store.version_token(&conflict.id).unwrap();
    let html_before = fs::read(store.html_path(&conflict.id)).unwrap();
    let meta_before = fs::read(store.meta_path(&conflict.id)).unwrap();
    match store.update_from_turn(
        &conflict.id,
        &conflict_base.body_html,
        "<p>assistant</p>",
        None,
        &conflict_token,
        |_| Ok(CSS_A.to_string()),
    ) {
        Err(StoreError::VersionMismatch { current }) => {
            assert_eq!(*current, conflict_current, "complete current token");
        }
        other => panic!("content overlap must refuse, got {other:?}"),
    }
    assert_eq!(
        fs::read(store.html_path(&conflict.id)).unwrap(),
        html_before
    );
    assert_eq!(
        fs::read(store.meta_path(&conflict.id)).unwrap(),
        meta_before
    );

    // A chosen design is a written field and cannot overwrite a concurrent
    // design, even though the body itself is unchanged.
    let design_doc = store.create("Design conflict", "plain", CSS_A).unwrap();
    store
        .update(&design_doc.id, None, Some("<p>base</p>"), CSS_A, None)
        .unwrap();
    let design_base = store.read(&design_doc.id).unwrap();
    let design_token = store.version_token(&design_doc.id).unwrap();
    store
        .apply_design(&design_doc.id, "editorial", CSS_B, None)
        .unwrap();
    let html_before = fs::read(store.html_path(&design_doc.id)).unwrap();
    let meta_before = fs::read(store.meta_path(&design_doc.id)).unwrap();
    assert!(matches!(
        store.update_from_turn(
            &design_doc.id,
            &design_base.body_html,
            "<p>assistant</p>",
            Some("manuscript"),
            &design_token,
            |_| Ok(CSS_A.to_string()),
        ),
        Err(StoreError::VersionMismatch { .. })
    ));
    assert_eq!(
        fs::read(store.html_path(&design_doc.id)).unwrap(),
        html_before
    );
    assert_eq!(
        fs::read(store.meta_path(&design_doc.id)).unwrap(),
        meta_before
    );
}

/// Every file of a document's package, so a refusal can be shown to change
/// nothing at all — body, metadata and history alike.
fn package_snapshot(store: &DocumentStore, id: &str) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = std::fs::read_dir(store.package_dir(id))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

fn set_log(value: serde_json::Value) -> Vec<crate::document_state::StateOperation> {
    vec![crate::document_state::StateOperation::Set {
        path: vec!["log".into()],
        value,
    }]
}

fn assert_never_asks_to_shrink(message: &str) {
    for word in ["split", "shorten", "smaller", "reduce", "remove"] {
        assert!(
            !message.to_lowercase().contains(word),
            "the refusal must not ask the author to {word} anything: {message}"
        );
    }
}

/// CONFORMANCE: REQ-PAP-176 / UT-PAP-861
/// COUNTEREXAMPLE: a fixed 64 KiB constant refuses the 1 MiB state; a check on
/// the state alone admits a write that leaves the body over the maximum; the
/// refusal reports the document maximum instead of the room; the serialized
/// length is measured instead of the stored one.
#[test]
fn ut_pap_861_state_uses_the_room_the_document_leaves() {
    const MAX: usize = crate::store::MAX_DOCUMENT_BYTES;
    let (_dir, store) = store();
    let (id, _) = seeded(&store);
    let state_write = |value: serde_json::Value| {
        let token = store.version_token(&id).unwrap();
        store.update_state(&id, &set_log(value), &token, |_| Ok(CSS_A.to_string()))
    };

    // Large accepted: about 1 MiB, sixteen times the former constant.
    let rest_before = store.read(&id).unwrap().body_html;
    let large = "y".repeat(1024 * 1024);
    let (_, state, body) = state_write(serde_json::json!(large)).expect("1 MiB state saves");
    assert_eq!(
        state,
        serde_json::json!({ "log": large }),
        "the state comes back whole"
    );
    assert_eq!(
        crate::tools::strip_state(&body),
        rest_before,
        "every byte outside the state element is unchanged"
    );

    // Exact fit: the room is the maximum less the rest of the body.
    let stored = crate::tools::state_json(&body).unwrap().len();
    let available = MAX - (body.len() - stored);
    let wrapper = r#"{"log":""}"#.len();
    let fit = "y".repeat(available - wrapper);
    let (_, _, full) = state_write(serde_json::json!(fit)).expect("exact fit is admitted");
    assert_eq!(full.len(), MAX, "the document is exactly at its maximum");

    // One byte over: refused with the true room, and nothing changes.
    let stored_full = store.read(&id).unwrap().body_html;
    let rest = stored_full.len() - crate::tools::state_json(&stored_full).unwrap().len();
    let room = MAX - rest;
    let before = package_snapshot(&store, &id);
    let over = state_write(serde_json::json!(format!("{fit}y")))
        .expect_err("one byte past the room is refused");
    match &over {
        StoreError::StateTooLarge { actual, available } => {
            assert_eq!(
                *actual,
                room + 1,
                "actual is the stored length it would have had"
            );
            assert_eq!(
                *available, room,
                "available is the room the document leaves"
            );
        }
        other => panic!("expected StateTooLarge, got {other:?}"),
    }
    let message = over.to_string();
    assert!(
        message.contains(&(room + 1).to_string()) && message.contains(&room.to_string()),
        "the refusal names both numbers: {message}"
    );
    assert_never_asks_to_shrink(&message);
    assert_eq!(
        package_snapshot(&store, &id),
        before,
        "a refused state write leaves body, metadata and history byte-identical"
    );

    // Escaping counts: `<` is stored as six bytes, so a value that fits by its
    // serialized length but not as stored is refused.
    let angles = "<".repeat(room / 2);
    assert!(
        serde_json::to_string(&serde_json::json!({ "log": angles }))
            .unwrap()
            .len()
            <= room
    );
    match state_write(serde_json::json!(angles)) {
        Err(StoreError::StateTooLarge { actual, available }) => {
            assert_eq!(actual, 6 * (room / 2) + wrapper, "measured as stored");
            assert_eq!(available, room);
        }
        other => panic!("expected StateTooLarge for escaped state, got {other:?}"),
    }
    assert_eq!(package_snapshot(&store, &id), before);
}

/// CONFORMANCE: REQ-PAP-006 / UT-PAP-862
/// COUNTEREXAMPLE: only the request size is checked, so carried state takes the
/// stored body past the maximum; an over-size document can no longer be made
/// smaller.
#[test]
fn ut_pap_862_no_write_grows_a_document_past_the_maximum() {
    const MAX: usize = crate::store::MAX_DOCUMENT_BYTES;
    let (_dir, store) = store();
    let (id, _) = seeded(&store);
    // Plain text after the anchored heading gains no anchor, so the proposed
    // body is exactly the body that would be stored.
    let anchored = store.read(&id).unwrap().body_html;
    let padded = |len: usize| format!("{anchored}{}", "y".repeat(len - anchored.len()));
    let save = |body: &str| store.update(&id, None, Some(body), CSS_A, None);

    // Exact fit is admitted.
    save(&padded(MAX)).expect("a body exactly at the maximum saves");
    assert_eq!(store.read(&id).unwrap().body_html.len(), MAX);

    // Growth past the maximum is refused and changes nothing.
    let before = package_snapshot(&store, &id);
    let over = save(&padded(MAX + 1)).expect_err("one byte past the maximum is refused");
    match &over {
        StoreError::DocumentTooLarge { actual, limit } => {
            assert_eq!(*actual, MAX + 1, "actual is the body that would be stored");
            assert_eq!(*limit, MAX);
        }
        other => panic!("expected DocumentTooLarge, got {other:?}"),
    }
    let message = over.to_string();
    assert!(message.contains(&(MAX + 1).to_string()) && message.contains(&MAX.to_string()));
    assert_never_asks_to_shrink(&message);
    assert_eq!(package_snapshot(&store, &id), before);

    // Carried state counts: a save without the state element that fits on its
    // own is refused when the stored state carried into it does not.
    let (_dir2, carried) = self::store();
    let (doc, token) = seeded(&carried);
    carried
        .update_state(
            &doc,
            &set_log(serde_json::json!("z".repeat(1024 * 1024))),
            &token,
            |_| Ok(CSS_A.to_string()),
        )
        .expect("seed a 1 MiB state");
    let seeded_body = carried.read(&doc).unwrap().body_html;
    let without_state = crate::tools::strip_state(&seeded_body);
    let fits_alone = format!(
        "{without_state}{}",
        "y".repeat(MAX - 512 * 1024 - without_state.len())
    );
    assert!(fits_alone.len() < MAX, "the submitted body alone fits");
    let before = package_snapshot(&carried, &doc);
    let refused = carried
        .update(&doc, None, Some(&fits_alone), CSS_A, None)
        .expect_err("the carried state takes the stored body past the maximum");
    assert!(
        matches!(refused, StoreError::DocumentTooLarge { limit: MAX, .. }),
        "expected DocumentTooLarge, got {refused:?}"
    );
    assert_eq!(package_snapshot(&carried, &doc), before);

    // Never locked: an over-size body left by an older release can still be
    // made smaller, even while it stays over the maximum.
    let current = store.read(&id).unwrap();
    store
        .write_document(&current.meta, &padded(MAX + 4096), CSS_A)
        .expect("write an over-size body directly");
    save(&padded(MAX + 1024)).expect("a shrinking write is admitted");
    assert_eq!(store.read(&id).unwrap().body_html.len(), MAX + 1024);
}

#[test]
fn ut_pap_1133_chat_turn_library_items_round_trip_and_legacy_compat() {
    // CONFORMANCE: REQ-PAP-356 / UT-PAP-1133
    // COUNTEREXAMPLE: legacy ChatTurn JSON without library_items fails to
    // deserialize, or library_items drops fields on round-trip.
    let legacy_json = serde_json::json!({
        "role": "assistant",
        "text": "Earlier reply",
        "timestamp": "2026-10-01T12:00:00Z"
    });
    let legacy: ChatTurn = serde_json::from_value(legacy_json).expect("legacy turn");
    assert!(legacy.library_items.is_none());
    let reserialized = serde_json::to_value(&legacy).unwrap();
    assert!(reserialized.get("library_items").is_none());

    let mut rich = ChatTurn::now("assistant", "Found two COPD cases.");
    rich.library_items = Some(crate::store::LibraryPresentation {
        identity_ref: "abc123".into(),
        heading: Some("COPD matches".into()),
        show_in_library: true,
        items: vec![
            crate::store::PresentedLibraryItem {
                kind: crate::store::PresentedItemKind::Document,
                id: "doc-1".into(),
                title: "63/m with COPD".into(),
                path: Some("Respiratory / Exacerbated COPD".into()),
                note: Some("Primary case".into()),
                archived: false,
                immutable: false,
            },
            crate::store::PresentedLibraryItem {
                kind: crate::store::PresentedItemKind::Folder,
                id: "fld-1".into(),
                title: "Exacerbated COPD".into(),
                path: Some("Prevention".into()),
                note: None,
                archived: false,
                immutable: false,
            },
        ],
    });
    let encoded = serde_json::to_string(&rich).unwrap();
    let decoded: ChatTurn = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, rich);
}

/// CONFORMANCE: REQ-PAP-007 / UT-PAP-030
/// CONFORMANCE: REQ-PAP-442 / UT-PAP-1140
/// COUNTEREXAMPLE: Desktop `render_standalone` interpolates unescaped quotes or `<script>` from `meta.design` out of `<style data-papyrus-design="...">`.
#[test]
fn ut_pap_030_desktop_render_standalone_escapes_design_attribute() {
    let (_dir, doc_store) = store();
    let mut meta = doc_store
        .create("Desktop Escape Test", "plain", "")
        .expect("create");
    meta.design = r#"plain"><script>alert(1)</script><style x='"#.into();
    let rendered = crate::document_store::render::render_standalone(&meta, "<p>Body</p>", "");
    assert!(
        !rendered.contains(r#""><script>"#),
        "meta.design must not break out of data-papyrus-design attribute"
    );
    assert!(rendered.contains(
        r#"data-papyrus-design="plain&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;&lt;style x=&#39;""#
    ));
}

#[test]
fn ut_pap_1206_chat_turn_comment_reference_mentions_skills_round_trip_and_sanitization() {
    // CONFORMANCE: REQ-PAP-460 / UT-PAP-1206
    // COUNTEREXAMPLE: legacy ChatTurn JSON fails to deserialize, raw HTML or
    // script/style text leaks into CommentReference.quote, unsafe anchors are
    // accepted, or multi-byte UTF-8 clipping panics.
    let legacy_json = serde_json::json!({
        "role": "user",
        "text": "Earlier prompt",
        "timestamp": "2026-10-01T12:00:00Z"
    });
    let legacy: ChatTurn = serde_json::from_value(legacy_json).expect("legacy turn");
    assert!(legacy.comment_reference.is_none());
    assert!(legacy.mentions.is_empty());
    assert!(legacy.skills.is_empty());
    assert_eq!(legacy.model_history_text(), "Earlier prompt");
    let serialized_legacy = serde_json::to_value(&legacy).unwrap();
    assert!(serialized_legacy.get("comment_reference").is_none());
    assert!(serialized_legacy.get("mentions").is_none());
    assert!(serialized_legacy.get("skills").is_none());

    let extracted = crate::store::CommentReference::from_target_html(
        r#"<p data-papyrus-anchor="sec-intro_1"><script>alert('xss')</script><style>.x{color:red}</style>Hello <strong>world</strong> &amp; friends</p>"#,
    )
    .expect("extracted reference");
    assert_eq!(extracted.anchor.as_deref(), Some("sec-intro_1"));
    assert_eq!(extracted.tag.as_deref(), Some("p"));
    assert!(!extracted.quote.contains("alert"));
    assert!(!extracted.quote.contains("color:red"));
    assert!(!extracted.quote.contains('<'));
    assert!(extracted.quote.contains("Hello world"));

    let bad_anchor = crate::store::CommentReference::from_target_html(
        r#"<img data-papyrus-anchor="bad anchor/.." src="data:image/png;base64,AAA" alt="Chart overview">"#,
    )
    .expect("img fallback reference");
    assert!(bad_anchor.anchor.is_none());
    assert_eq!(bad_anchor.quote, "Chart overview");

    let tag_fallback =
        crate::store::CommentReference::from_target_html(r#"<hr data-papyrus-anchor="sec-2">"#)
            .expect("tag fallback");
    assert_eq!(tag_fallback.anchor.as_deref(), Some("sec-2"));
    assert_eq!(tag_fallback.quote, "[hr]");

    let long_utf8 = format!("<p>{}</p>", "ä".repeat(300));
    let clipped = crate::store::CommentReference::from_target_html(&long_utf8).unwrap();
    assert_eq!(clipped.quote.chars().count(), 240);
    assert!(clipped.quote.ends_with('…'));

    let mut rich = ChatTurn::now("user", "/ste Compare \"quoted\" passage");
    rich.comment_reference = Some(crate::store::CommentReference {
        quote: "Say \"hello\" & clarify".into(),
        anchor: Some("sec-1".into()),
        tag: Some("p".into()),
        style_id: None,
        style_label: None,
        destination: None,
    });
    rich.mentions.push(crate::store::ChatTurnMention {
        source_id: "src-1".into(),
        kind: "library_document".into(),
        label: "Spec Doc".into(),
        document_id: Some("doc-9".into()),
        folder_id: None,
    });
    rich.skills = vec!["ste".into(), "tone".into()];

    let encoded = serde_json::to_string(&rich).unwrap();
    let decoded: ChatTurn = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, rich);
    assert_eq!(
        decoded.model_history_text(),
        "[Comment on \"Say 'hello' & clarify\"]: /ste Compare \"quoted\" passage"
    );
    assert_eq!(decoded.text, "/ste Compare \"quoted\" passage");
}

// CONFORMANCE: REQ-PAP-360 / UT-PAP-1268
// COUNTEREXAMPLE: a background metadata reader races DocumentStore::create between document.html
// and meta.json and reports StoreError::Corrupt("has a document.html but no meta.json") instead
// of serializing on lock_doc and observing the committed DocumentMeta.
#[test]
fn ut_pap_1268_read_meta_published_waits_for_concurrent_publication() {
    let (_dir, store) = store();
    let store = std::sync::Arc::new(store);
    let (hook_hit_tx, hook_hit_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();

    let writer_store = std::sync::Arc::clone(&store);
    let writer = std::thread::spawn(move || {
        crate::document_store::repository::PACKAGE_PUBLICATION_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |id| {
                hook_hit_tx.send(id.to_owned()).unwrap();
                release_rx.recv().unwrap();
            }));
        });
        let created = writer_store.create("Published Title", "plain", "body{}");
        crate::document_store::repository::PACKAGE_PUBLICATION_HOOK
            .with(|hook| *hook.borrow_mut() = None);
        created.unwrap()
    });

    let doc_id = hook_hit_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("PACKAGE_PUBLICATION_HOOK must pause create between document.html and meta.json");

    // Unlocked read_meta hits the incomplete package window directly (fault condition).
    let unlocked_err = store
        .read_meta(&doc_id)
        .expect_err("unlocked read_meta sees document.html without meta.json");
    assert!(
        unlocked_err
            .to_string()
            .contains("has a document.html but no meta.json"),
        "unexpected unlocked error: {unlocked_err}"
    );

    // read_meta_published serializes on lock_doc until meta.json is published.
    let reader_store = std::sync::Arc::clone(&store);
    let reader_id = doc_id.clone();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        result_tx
            .send(reader_store.read_meta_published(&reader_id))
            .unwrap();
    });

    assert!(
        matches!(
            result_rx.recv_timeout(std::time::Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ),
        "read_meta_published must wait while lock_doc is held by create"
    );

    release_tx.send(()).unwrap();
    let created = writer.join().unwrap();
    let published = reader_rx_recv(&result_rx);
    reader.join().unwrap();
    assert_eq!(published.id, created.id);
    assert_eq!(published.title, "Published Title");
}

fn reader_rx_recv(
    rx: &std::sync::mpsc::Receiver<Result<DocumentMeta, StoreError>>,
) -> DocumentMeta {
    rx.recv_timeout(std::time::Duration::from_secs(5))
        .expect("read_meta_published must finish once publication releases lock_doc")
        .expect("published package must read cleanly")
}
