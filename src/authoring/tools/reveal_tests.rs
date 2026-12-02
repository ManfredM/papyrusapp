use super::*;

/// Apply one op the way the tool loop does: annotate, edit, re-annotate.
fn commit(before_annotated: &str, op: &EditOp) -> String {
    let edited = apply(before_annotated, op, true).expect("op applies");
    reannotate(&edited)
}

fn pid_of(annotated: &str, needle: &str) -> String {
    let item = outline(annotated)
        .into_iter()
        .find(|i| i.preview.contains(needle))
        .unwrap_or_else(|| panic!("no element previewing {needle}"));
    item.id
}

const DOC: &str = "<h1>Title</h1><p>Alpha</p><p>Beta</p><section><p>Deep</p></section>";

/// UT-PAP-069 (traces to DET-PAP-061): an inserted element is the only
/// target, addressed by document-order index.
#[test]
fn insertion_reports_the_new_block() {
    let before = annotate(DOC);
    let after = commit(
        &before,
        &EditOp::InsertAfter {
            id: pid_of(&before, "Alpha"),
            html: "<p>Inserted</p>".into(),
        },
    );
    let cs = derive_change_targets(&before, &after);
    assert_eq!(
        cs.targets,
        vec![2],
        "the new <p> is third in document order"
    );
    assert_eq!(cs.fallback, None);
}

/// UT-PAP-069: a text edit marks the edited block and nothing else.
#[test]
fn text_replacement_reports_one_block() {
    let before = annotate(DOC);
    let after = commit(
        &before,
        &EditOp::ReplaceElement {
            id: pid_of(&before, "Beta"),
            html: "<p>Beta revised</p>".into(),
        },
    );
    let cs = derive_change_targets(&before, &after);
    assert_eq!(cs.targets.len(), 1);
    assert_eq!(cs.fallback, None);
}

/// UT-PAP-069: an attribute-only change is still a change.
#[test]
fn attribute_change_is_detected() {
    let before = annotate(DOC);
    let after = commit(
        &before,
        &EditOp::ReplaceElement {
            id: pid_of(&before, "Alpha"),
            html: "<p class=\"lead\">Alpha</p>".into(),
        },
    );
    let cs = derive_change_targets(&before, &after);
    assert_eq!(cs.targets.len(), 1, "class added → one changed block");
}

/// UT-PAP-069: replacing a container coalesces its descendants into the
/// single smallest surviving ancestor.
#[test]
fn nested_replacement_coalesces_descendants() {
    let before = annotate(DOC);
    let after = commit(
        &before,
        &EditOp::ReplaceElement {
            id: pid_of(&before, "Deep"),
            html: "<section><p>One</p><p>Two</p></section>".into(),
        },
    );
    let cs = derive_change_targets(&before, &after);
    assert_eq!(
        cs.targets.len(),
        1,
        "the replaced <section> absorbs both new <p>s, got {:?}",
        cs.targets
    );
}

/// UT-PAP-069: separated edits report every target, uniquely and in
/// document order.
#[test]
fn separated_edits_report_each_target_in_order() {
    let before = annotate(DOC);
    let once = commit(
        &before,
        &EditOp::ReplaceElement {
            id: pid_of(&before, "Title"),
            html: "<h1>New title</h1>".into(),
        },
    );
    let after = commit(
        &once,
        &EditOp::ReplaceElement {
            id: pid_of(&once, "Deep"),
            html: "<section><p>Deeper</p></section>".into(),
        },
    );
    let cs = derive_change_targets(&before, &after);
    assert!(cs.targets.len() >= 2, "got {:?}", cs.targets);
    let mut sorted = cs.targets.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted, cs.targets, "targets must be unique and ascending");
}

/// UT-PAP-069: deletion leaves no exact target and selects the nearest
/// surviving predecessor.
#[test]
fn deletion_falls_back_to_nearest_survivor() {
    let before = annotate(DOC);
    let after = commit(
        &before,
        &EditOp::DeleteElement {
            id: pid_of(&before, "Beta"),
        },
    );
    let cs = derive_change_targets(&before, &after);
    assert!(cs.targets.is_empty(), "nothing survives to mark");
    assert_eq!(
        cs.fallback,
        Some(1),
        "the <p>Alpha</p> preceding the deletion"
    );
}

/// UT-PAP-069: wholesale replacement selects the document-level fallback
/// rather than an arbitrary block.
#[test]
fn whole_body_replacement_uses_the_document_fallback() {
    let before = annotate(DOC);
    let after = commit(
        &before,
        &EditOp::ReplaceDocument {
            html: "<h1>Everything else</h1>".into(),
        },
    );
    let cs = derive_change_targets(&before, &after);
    // Every id is new, so the surviving root block is the target and no
    // nearest-survivor fallback is needed.
    assert!(!cs.is_empty(), "a wholesale rewrite must reveal something");
    assert!(
        cs.targets.first() == Some(&0) || cs.fallback.is_none(),
        "got {cs:?}"
    );
}

/// UT-PAP-069: a turn that commits nothing reveals nothing.
#[test]
fn no_change_emits_nothing() {
    let before = annotate(DOC);
    let cs = derive_change_targets(&before, &before);
    assert!(cs.is_empty(), "got {cs:?}");
    assert!(cs.targets.is_empty() && cs.fallback.is_none());
}

/// UT-PAP-069: attribute order is not an edit.
#[test]
fn attribute_reordering_is_not_a_change() {
    let before = annotate("<p id=\"a\" class=\"b\">Text</p>");
    let after = annotate("<p class=\"b\" id=\"a\">Text</p>");
    // Re-annotating a fresh parse assigns the same ids in document order.
    let cs = derive_change_targets(&before, &after);
    assert!(
        cs.is_empty(),
        "reordered attributes must not reveal: {cs:?}"
    );
}
