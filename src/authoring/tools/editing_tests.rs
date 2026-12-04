use super::*;
use crate::document_state::{apply_operations as apply_state_operations, StateOperation};

const BODY: &str = "<h1>Title</h1>\n<p>First para</p>\n<script>if (a < b && c > d) tick();</script>\n<table><thead><tr><th>Day</th><th>Act</th></tr></thead><tbody><tr><td>Sat</td><td>Hike</td></tr><tr><td>Sun</td><td>Market</td></tr></tbody></table>";

/// DET-PAP-138: anchors are durable and survive [`strip`] on purpose, so a
/// test asserting on markup *shape* removes them as well. That anchors are
/// minted, kept unique, and carried across a replacement is asserted
/// directly by UT-PAP-172 and UT-PAP-173 rather than inferred here.
fn plain(html: &str) -> String {
    strip_anchors(&strip(html))
}

fn pid_of(annotated: &str, tag: &str, contains: &str) -> String {
    outline(annotated)
        .into_iter()
        .find(|i| i.tag == tag && i.preview.contains(contains))
        .unwrap_or_else(|| panic!("no <{tag}> containing {contains:?}"))
        .id
}

#[test]
fn ut_pap_018_removed_ids_never_retarget_later_edits() {
    // CONFORMANCE: REQ-PAP-020 / UT-PAP-018
    // COUNTEREXAMPLE: replacing p2 deletes its highest-id child p3, then
    // reuses p3 for FIRST so the next child edit silently overwrites FIRST.
    let original = "<h1 data-pid=\"p1\">Heading<p data-pid=\"p4\">RELAUNCH</p></h1><p data-pid=\"p2\">FIRST<p data-pid=\"p5\">NEXT</p></p>".to_string();
    let parent = pid_of(&original, "p", "FIRST");
    let child = pid_of(&original, "p", "NEXT");
    let replaced = apply(
        &original,
        &EditOp::ReplaceElement {
            id: parent.clone(),
            html: "<p>FIRST</p>".into(),
        },
        false,
    )
    .unwrap();
    assert_eq!(
        plain(&read_element(&replaced, &parent).unwrap()),
        "<p>FIRST</p>"
    );
    assert!(matches!(apply(&replaced, &EditOp::ReplaceElement {
        id: child.clone(), html: "<p>NEXT</p>".into(),
    }, false), Err(ToolError::UnknownId(id)) if id == child));
    assert_eq!(
        plain(&replaced),
        "<h1>Heading<p>RELAUNCH</p></h1><p>FIRST</p>"
    );

    let original = annotate("<h1>Heading</h1><p>Delete me</p>");
    let deleted_id = pid_of(&original, "p", "Delete me");
    let mut current = apply(
        &original,
        &EditOp::DeleteElement {
            id: deleted_id.clone(),
        },
        false,
    )
    .unwrap();
    let heading = pid_of(&current, "h1", "Heading");
    let mut known = std::collections::HashSet::from([heading.clone(), deleted_id.clone()]);
    for number in 0..8 {
        current = apply(
            &current,
            &EditOp::InsertAfter {
                id: heading.clone(),
                html: format!("<p>New {number}</p>"),
            },
            false,
        )
        .unwrap();
        let id = pid_of(&current, "p", &format!("New {number}"));
        assert!(
            known.insert(id.clone()),
            "a removed identifier was recycled"
        );
        assert!(matches!(
            read_element(&current, &deleted_id),
            Err(ToolError::UnknownId(_))
        ));
        assert_eq!(
            plain(&read_element(&current, &heading).unwrap()),
            "<h1>Heading</h1>"
        );
        current = apply(&current, &EditOp::DeleteElement { id }, false).unwrap();
    }
    let whole = apply(
        &current,
        &EditOp::ReplaceDocument {
            html: "<h1>New whole body</h1>".into(),
        },
        false,
    )
    .unwrap();
    for id in known {
        assert!(matches!(
            read_element(&whole, &id),
            Err(ToolError::UnknownId(_))
        ));
    }
    assert_eq!(plain(&whole), "<h1>New whole body</h1>");

    for op in [
        EditOp::InsertBefore {
            id: "p1".into(),
            html: "<p data-pid=\"p1\">Fresh</p>".into(),
        },
        EditOp::InsertAfter {
            id: "p1".into(),
            html: "<p data-pid=\"p1\">Fresh</p>".into(),
        },
        EditOp::AppendChild {
            id: "p1".into(),
            html: "<p data-pid=\"p1\">Fresh</p>".into(),
        },
        EditOp::AppendDocument {
            html: "<p data-pid=\"p1\">Fresh</p>".into(),
        },
    ] {
        let initial = annotate("<section>Keep</section>");
        let result = apply(&initial, &op, false).unwrap();
        let new = pid_of(&result, "p", "Fresh");
        assert!(new.starts_with("p_") && new.len() == 34);
        assert!(new[2..].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(outline(&result).iter().filter(|e| e.id == "p1").count(), 1);
        assert_eq!(plain(&read_element(&result, &new).unwrap()), "<p>Fresh</p>");
        assert_eq!(
            outline(&result)[0].tag,
            if matches!(op, EditOp::InsertBefore { .. }) {
                "p"
            } else {
                "section"
            }
        );
        assert_eq!(tag_of(&result, "p1").as_deref(), Some("section"));
    }
}

/// UT-PAP-172 (traces to DET-PAP-138): the three properties the whole
/// design rests on — every element gets exactly one anchor, re-minting
/// leaves existing ones byte-identical, and `strip` never removes one.
#[test]
fn ut_pap_172_anchors_are_minted_once_uniquely_and_survive_stripping() {
    let body =
        "<section><h1>T</h1><p>a</p></section><p data-papyrus-anchor=\"0123456789abcdef\">kept</p>";
    let out = anchor(body);
    let ids = anchors(&out);
    assert_eq!(ids.len(), 4, "every element carries exactly one anchor");
    assert!(
        ids.iter().all(|v| valid_anchor(v)),
        "anchors are 16 lowercase hex: {ids:?}"
    );
    let unique: HashSet<&String> = ids.iter().collect();
    assert_eq!(
        unique.len(),
        ids.len(),
        "anchors are unique within a document"
    );
    assert!(
        ids.contains(&"0123456789abcdef".to_string()),
        "an existing anchor is kept, never re-minted"
    );

    assert_eq!(anchor(&out), out, "re-minting is byte-identical");

    // Durable, unlike `data-pid`: removing it is what left a frame-side
    // stable lookup matching nothing (issue #312).
    let stripped = strip(&annotate(&out));
    assert_eq!(anchors(&stripped), ids, "strip removes ids, never anchors");
    assert!(
        !stripped.contains("data-pid"),
        "and still removes every data-pid"
    );
    assert_eq!(
        strip(&annotate(body)),
        body,
        "the round-trip invariant holds"
    );

    // A pasted block must not take over the identity of the block it was
    // copied from, and markup Papyrus did not write is not trusted.
    let dup = "<p data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">one</p><p data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">copy</p>";
    let fixed = anchors(&anchor(dup));
    assert_eq!(fixed.len(), 2);
    assert_ne!(fixed[0], fixed[1], "the duplicate is re-minted");
    assert_eq!(
        fixed[0], "aaaaaaaaaaaaaaaa",
        "the first occurrence keeps it"
    );
    for bad in [
        "<p data-papyrus-anchor=\"NOTHEX\">x</p>",
        "<p data-papyrus-anchor=\"AAAAAAAAAAAAAAAA\">x</p>",
    ] {
        let v = anchors(&anchor(bad));
        assert!(valid_anchor(&v[0]), "a malformed anchor is replaced: {v:?}");
    }

    // DET-PAP-138: script and style are not passages, and anchoring the
    // reserved ledger <script> defeated the check that refuses to publish a
    // document already carrying a proof marker (REQ-PAP-055).
    let with_script = anchor("<p>x</p><script>tick()</script><style>a{}</style>");
    assert_eq!(
        anchors(&with_script).len(),
        1,
        "only the paragraph is anchored"
    );
    assert!(
        with_script.contains("<script>tick()</script>"),
        "script untouched"
    );
    assert!(
        with_script.contains("<style>a{}</style>"),
        "style untouched"
    );
}

/// UT-PAP-172 (traces to DET-PAP-138): a body that arrives without anchors
/// keeps the ones it had. Found by IT-PAP-063 and the document-reference
/// scenario: minting afresh made writing the same bytes twice produce
/// different output, so every save churned every anchor — the version token
/// moved under a writer who had changed nothing, and every comment in the
/// document would have detached the next time its author pressed save.
#[test]
fn ut_pap_172_a_round_trip_that_dropped_anchors_gets_them_back() {
    let stored = anchor("<h1>Title</h1><p>One</p><p>Two</p>");
    let ids = anchors(&stored);

    // The same document, returned with no anchors at all.
    let again = anchor_preserving(&stored, &strip_anchors(&stored));
    assert_eq!(
        anchors(&again),
        ids,
        "identical bytes keep identical anchors"
    );
    assert_eq!(
        anchor_preserving(&stored, &strip_anchors(&stored)),
        again,
        "and the write is idempotent, so a token cannot move on its own"
    );

    // A deleted passage must not hand its identity to the next one, which
    // would silently move somebody's comment onto a different paragraph.
    let without_first_p = anchor_preserving(&stored, "<h1>Title</h1><p>Two</p>");
    let after = anchors(&without_first_p);
    assert!(after.contains(&ids[0]), "the heading is unchanged");
    assert!(
        after.contains(&ids[2]),
        "the surviving passage keeps its own anchor"
    );
    assert!(
        !after.contains(&ids[1]),
        "and the deleted passage's anchor is not transplanted onto it"
    );

    // A reworded passage is not matched by this path — identity is carried
    // by the paths that know an edit happened, never guessed from a
    // coincidence of position.
    let reworded = anchors(&anchor_preserving(
        &stored,
        "<h1>Title</h1><p>One</p><p>Changed</p>",
    ));
    assert!(
        reworded.contains(&ids[1]),
        "the untouched passage is matched"
    );
    assert!(
        !reworded.contains(&ids[2]),
        "the reworded one mints rather than guesses"
    );

    // Repeated identical passages are consumed in document order.
    let twins = anchor("<p>Same</p><p>Same</p>");
    let twin_ids = anchors(&twins);
    assert_eq!(
        anchors(&anchor_preserving(&twins, &strip_anchors(&twins))),
        twin_ids,
        "identical siblings keep their own anchors, in order"
    );

    // A document with no previous version mints, rather than failing.
    assert_eq!(anchors(&anchor_preserving("", "<p>New</p>")).len(), 1);
}

/// UT-PAP-173 (traces to DET-PAP-138): the single point at which a
/// rewritten paragraph keeps the identity a reader commented on.
#[test]
fn ut_pap_173_an_edit_carries_the_anchor_across_a_replacement() {
    let ann = annotate(&anchor("<h1>T</h1><p>before</p><p>other</p>"));
    let target = pid_of(&ann, "p", "before");
    let before = anchor_of(&ann, &target).expect("target is anchored");

    let replaced = apply(
        &ann,
        &EditOp::ReplaceElement {
            id: target.clone(),
            html: "<p>after</p>".into(),
        },
        false,
    )
    .unwrap();
    assert!(replaced.contains("after"), "the edit landed");
    assert!(
        anchors(&replaced).contains(&before),
        "a rewritten paragraph keeps its identity — else it reads as deleted"
    );

    // Replacement markup bearing its own anchor keeps it.
    let ann2 = annotate(&anchor("<p>x</p>"));
    let only = pid_of(&ann2, "p", "x");
    let own = apply(
        &ann2,
        &EditOp::ReplaceElement {
            id: only,
            html: "<p data-papyrus-anchor=\"beefbeefbeefbeef\">y</p>".into(),
        },
        false,
    )
    .unwrap();
    assert!(anchors(&own).contains(&"beefbeefbeefbeef".to_string()));

    // Insertions mint; deletion removes and nothing inherits it.
    let ann3 = annotate(&anchor("<p>a</p>"));
    let p = pid_of(&ann3, "p", "a");
    let grown = apply(
        &ann3,
        &EditOp::InsertAfter {
            id: p.clone(),
            html: "<p>b</p>".into(),
        },
        false,
    )
    .unwrap();
    let grown_ids = anchors(&grown);
    assert_eq!(grown_ids.len(), 2, "the new element is anchored");
    assert_eq!(
        grown_ids.iter().collect::<HashSet<_>>().len(),
        2,
        "and distinctly"
    );
    let gone = anchors(&apply(&ann3, &EditOp::DeleteElement { id: p }, false).unwrap());
    assert!(
        gone.is_empty(),
        "a deleted passage takes its anchor with it"
    );

    // Replacing the document is honestly a document of all-new passages.
    let fresh = anchors(
        &apply(
            &ann3,
            &EditOp::ReplaceDocument {
                html: "<p>all new</p>".into(),
            },
            false,
        )
        .unwrap(),
    );
    assert_eq!(fresh.len(), 1);
    assert!(!anchors(&ann3).contains(&fresh[0]), "every anchor is new");
}

/// UT-PAP-018 (traces to DET-PAP-018)
#[test]
fn ut_pap_018_annotate_edit_byte_preserving() {
    // Round-trip fidelity, including the script with < and >.
    assert_eq!(
        strip(&annotate(BODY)),
        BODY,
        "annotate->strip must be byte-identical"
    );

    let ann = annotate(BODY);

    // Outline reaches nested elements: a <td> at depth >= 3 exists.
    let ol = outline(&ann);
    assert!(
        ol.iter().any(|i| i.tag == "td" && i.depth >= 3),
        "deep cells are addressable"
    );
    assert!(ol.iter().any(|i| i.tag == "h1" && i.preview == "Title"));

    // read_element returns clean outer HTML (no data-pid).
    let sat_cell = pid_of(&ann, "td", "Sat");
    let read = read_element(&ann, &sat_cell).unwrap();
    assert_eq!(read, "<td>Sat</td>");
    assert!(!read.contains("data-pid"));

    // Replace one cell — only that cell changes; script preserved.
    let edited = apply(
        &ann,
        &EditOp::ReplaceElement {
            id: sat_cell,
            html: "<td>Friday</td>".into(),
        },
        true,
    )
    .unwrap();
    let out = plain(&edited);
    assert!(out.contains("<td>Friday</td>"), "cell replaced");
    assert!(
        out.contains("<td>Hike</td>") && out.contains("<td>Market</td>"),
        "sibling cells intact"
    );
    assert!(
        out.contains("if (a < b && c > d) tick();"),
        "script preserved verbatim"
    );
    assert_eq!(out.matches("<table>").count(), 1);

    // Unknown id.
    assert!(matches!(
        apply(
            &ann,
            &EditOp::ReplaceElement {
                id: "p999".into(),
                html: "x".into()
            },
            true
        ),
        Err(ToolError::UnknownId(_))
    ));

    // ReplaceDocument.
    let replaced = plain(
        &apply(
            &ann,
            &EditOp::ReplaceDocument {
                html: "<p>All new</p>".into(),
            },
            true,
        )
        .unwrap(),
    );
    assert_eq!(replaced, "<p>All new</p>");

    // Missing-end-tag fallback (DET-PAP-018 4a): an unclosed <table> at EOF
    // (a persisted earlier corruption) must not silently swallow
    // insert_after/append_child — lol_html's after/append attach to the
    // absent end tag, so the fragment lands at EOF instead.
    let unclosed = "<h1>Plan</h1><table><tbody><tr><td>Sa</td><td>Brunch</td></tr>";
    let ann_u = annotate(unclosed);
    assert_eq!(strip(&ann_u), unclosed, "unclosed body still round-trips");
    let table = pid_of(&ann_u, "table", "");
    let after = apply(
        &ann_u,
        &EditOp::InsertAfter {
            id: table.clone(),
            html: "<p><a href=\"https://maps.example\">Karte</a></p>".into(),
        },
        false,
    )
    .unwrap();
    assert!(
        plain(&after).ends_with("</table><p><a href=\"https://maps.example\">Karte</a></p>"),
        "insert_after closes the dangling table then lands at EOF (else the browser foster-parents the <p> above the table): {}",
        plain(&after)
    );
    let appended = apply(
        &ann_u,
        &EditOp::AppendChild {
            id: table,
            html: "<tr><td>So</td><td>Markt</td></tr>".into(),
        },
        false,
    )
    .unwrap();
    assert!(
        plain(&appended).ends_with("<tr><td>So</td><td>Markt</td></tr></table>"),
        "append_child lands inside at EOF and closes the dangling table"
    );
    // Step 8 (DET-PAP-018 4b): implicitly-closed element (<td>x</tr>) —
    // edits always LAND (never a silent no-op); lol_html consumes the
    // mismatched closer on replace/delete. Pins tag-soup semantics.
    let soup =
        "<table><tbody><tr><td>Fri</td><td> Drinking</tr><tr><td>Sat</td></tr></tbody></table>";
    let ann_s = annotate(soup);
    let td = pid_of(&ann_s, "td", "Drinking");
    let replaced = plain(
        &apply(
            &ann_s,
            &EditOp::ReplaceElement {
                id: td.clone(),
                html: "<td>Dinner</td>".into(),
            },
            false,
        )
        .unwrap(),
    );
    assert!(
        replaced.contains("<td>Dinner</td>") && !replaced.contains("Drinking"),
        "replace lands on implicitly-closed cell: {replaced}"
    );
    let deleted = plain(&apply(&ann_s, &EditOp::DeleteElement { id: td.clone() }, false).unwrap());
    assert!(
        !deleted.contains("Drinking") && deleted.contains("Sat"),
        "delete lands, siblings intact: {deleted}"
    );
    let inserted = plain(
        &apply(
            &ann_s,
            &EditOp::InsertAfter {
                id: td,
                html: "<td>NEW</td>".into(),
            },
            false,
        )
        .unwrap(),
    );
    assert!(
        inserted.contains("NEW") && inserted.contains("Drinking"),
        "insert_after lands, original kept: {inserted}"
    );

    // A closed element is untouched by the fallback: normal path still used.
    let li_body = "<ul><li>a</li></ul>";
    let ann_li = annotate(li_body);
    let ul = pid_of(&ann_li, "ul", "");
    let normal = plain(
        &apply(
            &ann_li,
            &EditOp::AppendChild {
                id: ul,
                html: "<li>b</li>".into(),
            },
            false,
        )
        .unwrap(),
    );
    assert_eq!(
        normal, "<ul><li>a</li><li>b</li></ul>",
        "closed container appends inside, not at EOF"
    );
}

/// CONFORMANCE: REQ-PAP-020 / UT-PAP-018
/// CONFORMANCE: REQ-PAP-022 / UT-PAP-018
/// COUNTEREXAMPLE: A local JavaScript change rewrites the whole script,
/// applies one hunk before another fails, guesses a duplicate match, or
/// changes script attributes, sibling code, or surrounding document bytes.
#[test]
fn ut_pap_018_script_edits_are_atomic_precise_and_refusal_safe() {
    let body = "<p data-x=\"keep\">before</p>\n<script nonce=\"abc\" type=\"module\">const α = 1;\nif (a < b && c > d) { tick('&'); }\nconst tail = 2;</script>\n<script>other();</script>";
    let annotated = annotate(body);
    let script = outline(&annotated)
        .into_iter()
        .find(|item| item.tag == "script")
        .unwrap()
        .id;
    let operation = EditOp::EditScript {
        id: script.clone(),
        edits: vec![
            ScriptReplacement {
                old_code: "const α = 1;".into(),
                new_code: "const α = 3;".into(),
            },
            ScriptReplacement {
                old_code: "tick('&');".into(),
                new_code: "tock('&');".into(),
            },
        ],
    };
    let edited = apply(&annotated, &operation, true).unwrap();
    assert_eq!(
        strip(&edited),
        "<p data-x=\"keep\">before</p>\n<script nonce=\"abc\" type=\"module\">const α = 3;\nif (a < b && c > d) { tock('&'); }\nconst tail = 2;</script>\n<script>other();</script>",
        "only both requested code fragments change"
    );
    assert_eq!(
        outline(&edited)
            .into_iter()
            .find(|item| item.tag == "script")
            .unwrap()
            .id,
        script,
        "the addressed script id remains stable"
    );

    let refused = |id: String, edits: Vec<ScriptReplacement>, expected: &str| {
        let error = apply(&annotated, &EditOp::EditScript { id, edits }, true).unwrap_err();
        assert!(
            error.to_string().contains(expected),
            "expected {expected:?}, got {error}"
        );
    };
    let replacement = |old: &str, new: &str| ScriptReplacement {
        old_code: old.into(),
        new_code: new.into(),
    };

    refused(script.clone(), vec![], "1 to 32");
    refused(
        script.clone(),
        vec![replacement("const α = 1;", "x"); 33],
        "1 to 32",
    );
    refused(script.clone(), vec![replacement("", "x")], "empty old_code");
    refused(
        script.clone(),
        vec![replacement("const α = 1;", "const α = 1;")],
        "at least one replacement",
    );
    refused(
        script.clone(),
        vec![replacement("missing", "x")],
        "was not found",
    );
    refused(
        script.clone(),
        vec![replacement("const", "let")],
        "not unique",
    );
    let overlapping_matches = annotate("<script>const value = 'aaaa';</script>");
    let overlapping_id = outline(&overlapping_matches).into_iter().next().unwrap().id;
    let error = apply(
        &overlapping_matches,
        &EditOp::EditScript {
            id: overlapping_id,
            edits: vec![replacement("aaa", "bbb")],
        },
        true,
    )
    .unwrap_err();
    assert!(error.to_string().contains("not unique"), "got {error}");
    refused(
        script.clone(),
        vec![
            replacement("const α = 1;", "const α = 4;"),
            replacement("α = 1", "α = 5"),
        ],
        "overlap",
    );
    refused(
        script.clone(),
        vec![
            replacement("const α = 1;", "const α = 4;"),
            replacement("missing", "x"),
        ],
        "was not found",
    );
    refused(
        script.clone(),
        vec![replacement("const α = 1;", "const α = '</ScRiPt>';")],
        "raw </script",
    );

    let paragraph = pid_of(&annotated, "p", "before");
    refused(
        paragraph,
        vec![replacement("before", "after")],
        "requires an executable inline <script>",
    );
    for (fragment, expected) in [
        (
            "<script src=\"data:text/javascript,tick()\"></script>",
            "without src",
        ),
        (
            "<script type=\"application/json\">{}</script>",
            "not executable JavaScript",
        ),
    ] {
        let candidate = annotate(fragment);
        let id = outline(&candidate).into_iter().next().unwrap().id;
        let error = apply(
            &candidate,
            &EditOp::EditScript {
                id,
                edits: vec![replacement("tick", "tock")],
            },
            true,
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "got {error}");
    }
    let state = annotate("<script type=\"application/json\" data-papyrus-state>{\"x\":1}</script>");
    let state_id = outline(&state).into_iter().next().unwrap().id;
    assert_eq!(
        apply(
            &state,
            &EditOp::EditScript {
                id: state_id,
                edits: vec![replacement("1", "2")],
            },
            true,
        )
        .unwrap_err(),
        ToolError::ProtectedElement
    );
}

/// UT-PAP-026 (traces to DET-PAP-018) — contextual structural guard.
#[test]
fn ut_pap_026_contextual_structural_guard() {
    let ann = annotate(BODY);
    let h1 = pid_of(&ann, "h1", "Title");
    let tbody = outline(&ann)
        .into_iter()
        .find(|i| i.tag == "tbody")
        .unwrap()
        .id;
    let sat_row = {
        // the tr whose descendants include "Sat"
        let ol = outline(&ann);
        // find a tr that appears just before the Sat cell — simplest: pick the 2nd tr overall (first data row)
        ol.into_iter().filter(|i| i.tag == "tr").nth(1).unwrap().id
    };

    // Bare <tr> beside a heading → rejected (parent-only outside its parent).
    let err = apply(
        &ann,
        &EditOp::InsertBefore {
            id: h1.clone(),
            html: "<tr><td>x</td></tr>".into(),
        },
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, ToolError::OrphanedFragment { ref got, .. } if got == "tr"),
        "got {err}"
    );

    // Replace a ROW with a <p> → rejected (the reported run-3 corruption:
    // a <p> is not a valid table row and the browser would foster-parent it).
    let err = apply(
        &ann,
        &EditOp::ReplaceElement {
            id: sat_row.clone(),
            html: "<p>Saturday: climb</p>".into(),
        },
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, ToolError::OrphanedFragment { ref got, .. } if got == "p"),
        "replacing a row with a <p> must be rejected: {err}"
    );

    // Append <tr> into the tbody → allowed, row lands inside the table.
    let ok = plain(
        &apply(
            &ann,
            &EditOp::AppendChild {
                id: tbody.clone(),
                html: "<tr><td>Fri</td><td>Dinner</td></tr>".into(),
            },
            true,
        )
        .unwrap(),
    );
    assert_eq!(ok.matches("<table>").count(), 1, "still one table");
    assert!(ok.contains("<td>Fri</td>"), "row appended inside table");

    // Replace a row with a row → allowed (row↔row); replace a cell with a cell → allowed.
    assert!(apply(
        &ann,
        &EditOp::ReplaceElement {
            id: sat_row,
            html: "<tr><td>Sat</td><td>Climb</td></tr>".into()
        },
        true
    )
    .is_ok());
    let sat_cell = pid_of(&ann, "td", "Sat");
    assert!(apply(
        &ann,
        &EditOp::ReplaceElement {
            id: sat_cell,
            html: "<td>Sunday</td>".into()
        },
        true
    )
    .is_ok());

    // Append a <li> into a <table> (wrong child) → rejected.
    let err = apply(
        &ann,
        &EditOp::AppendChild {
            id: tbody,
            html: "<li>x</li>".into(),
        },
        true,
    )
    .unwrap_err();
    assert!(
        matches!(err, ToolError::OrphanedFragment { ref got, .. } if got == "li"),
        "got {err}"
    );

    // Ordinary fragment beside an ordinary element → allowed.
    assert!(apply(
        &ann,
        &EditOp::InsertAfter {
            id: h1,
            html: "<p>ok</p>".into()
        },
        true
    )
    .is_ok());
}

/// UT-PAP-204 (traces to DET-PAP-159): a state write changes the state
/// element and nothing else. Comparisons are against whole strings rather
/// than a parse, because verbatim pass-through of every other byte is the
/// claim — and it is what lets DD-129 stand without touching DD-019.
#[test]
fn ut_pap_204_state_is_written_read_and_bounded_without_disturbing_the_document() {
    let body = "<h1>Plan</h1>\n<p>Body</p>\n<script>tick();</script>";

    // Absent: reading creates nothing.
    assert_eq!(state_json(body), None, "an ordinary body carries no state");
    assert_eq!(strip_state(body), body, "removing absent state is a no-op");

    // First write: appended as the last node, everything before it untouched.
    let once = set_state_json(body, r#"{"a":1}"#);
    assert!(
        once.ends_with(body),
        "every authored byte is unchanged:\n{once}"
    );
    assert!(
        once.starts_with("<script type=\"application/json\" data-papyrus-state>{\"a\":1}</script>"),
        "the element is the first node, so a standalone document can read it: {once}"
    );

    // Rewrite: in place, still exactly one, still nothing else moved.
    let twice = set_state_json(&once, r#"{"a":2}"#);
    assert_eq!(
        twice.matches("data-papyrus-state").count(),
        1,
        "exactly one state element: {twice}"
    );
    assert!(twice.ends_with(body), "surroundings unchanged: {twice}");
    assert_eq!(state_json(&twice).as_deref(), Some(r#"{"a":2}"#));

    // Round trip by value, over the characters that would have forced
    // escaping in an attribute.
    let value = serde_json::json!({"note": "a<b>c & \"d\"", "who": "Zoë"});
    let written = set_state_json(body, &serde_json::to_string(&value).unwrap());
    let read_back: serde_json::Value =
        serde_json::from_str(&state_json(&written).unwrap()).unwrap();
    assert_eq!(read_back, value, "the value survives the round trip");

    // Breakout: the one escape a JSON serializer does not perform.
    let hostile = serde_json::to_string(&serde_json::json!({"x": "</script><img>"})).unwrap();
    let stored = set_state_json(body, &hostile);
    assert!(
        !stored.contains("</script><img>"),
        "the element cannot be closed by its own content: {stored}"
    );
    assert!(
        stored.contains("\\u003c/script>"),
        "escaped as \\u003c: {stored}"
    );
    let recovered: serde_json::Value = serde_json::from_str(&state_json(&stored).unwrap()).unwrap();
    assert_eq!(
        recovered["x"], "</script><img>",
        "and still parses to the value"
    );

    // Anchors: the state element takes none, so passage identity, comment
    // anchoring and the PROOF_OPEN literal are all untouched.
    let anchored = anchor(&once);
    let start = anchored
        .find("<script type=\"application/json\"")
        .expect("state element present");
    let open_tag = &anchored[start..start + anchored[start..].find('>').unwrap()];
    assert!(
        !open_tag.contains(ANCHOR_ATTR),
        "the state element carries no passage anchor: {open_tag}"
    );

    // Strip returns the body to its pre-state bytes.
    assert_eq!(strip_state(&twice), body, "strip_state removes the element");

    // No fixed bound (issue #1282): state past the former 64 KiB constant is
    // written and read back whole; the document's room is UT-PAP-861's.
    let large = serde_json::to_string(&serde_json::json!({ "x": "y".repeat(256 * 1024) })).unwrap();
    assert!(
        large.len() > 64 * 1024,
        "the fixture is past the former bound"
    );
    let written = set_state_json(body, &large);
    assert_eq!(
        state_json(&written).as_deref(),
        Some(large.as_str()),
        "a 256 KiB state is stored whole, never truncated"
    );
}

/// CONFORMANCE: REQ-PAP-176 / UT-PAP-206
/// COUNTEREXAMPLE: a path operation replaces the root or a nested parent,
/// conflates deletion with a stored value, or exposes a successfully-mutated
/// prefix when a later operation in the same batch is invalid.
#[test]
fn ut_pap_206_state_path_operations_are_partial_distinct_and_atomic() {
    let current = serde_json::json!({
        "top": "keep",
        "group": { "left": 1, "right": 2 },
        "scalar": 7,
        "array": [1, 2],
        "empty_parent": { "only": true }
    });
    let operations = vec![
        StateOperation::Set {
            path: vec!["group".into(), "left".into()],
            value: serde_json::json!(9),
        },
        StateOperation::Set {
            path: vec!["created".into(), "inside".into()],
            value: serde_json::Value::Null,
        },
        StateOperation::Set {
            path: vec!["off".into()],
            value: serde_json::json!(false),
        },
        StateOperation::Set {
            path: vec!["zero".into()],
            value: serde_json::json!(0),
        },
        StateOperation::Set {
            path: vec!["blank".into()],
            value: serde_json::json!(""),
        },
        StateOperation::Delete {
            path: vec!["empty_parent".into(), "only".into()],
        },
        StateOperation::Delete {
            path: vec!["absent".into(), "leaf".into()],
        },
    ];
    let next = apply_state_operations(&current, &operations).expect("valid ordered batch");
    assert_eq!(next["top"], "keep", "unaddressed top-level field");
    assert_eq!(next["group"]["left"], 9, "addressed nested leaf");
    assert_eq!(next["group"]["right"], 2, "unaddressed nested sibling");
    assert_eq!(next["scalar"], 7, "unaddressed scalar");
    assert_eq!(
        next["array"],
        serde_json::json!([1, 2]),
        "unaddressed array"
    );
    assert_eq!(
        next["created"]["inside"],
        serde_json::Value::Null,
        "stored null"
    );
    assert_eq!(next["off"], false, "stored false");
    assert_eq!(next["zero"], 0, "stored zero");
    assert_eq!(next["blank"], "", "stored empty string");
    assert_eq!(
        next["empty_parent"],
        serde_json::json!({}),
        "delete does not prune parent"
    );
    assert!(
        next.get("absent").is_none(),
        "absent delete creates nothing"
    );

    for (label, operation) in [
        ("root", StateOperation::Delete { path: vec![] }),
        (
            "empty segment",
            StateOperation::Delete {
                path: vec!["".into()],
            },
        ),
        (
            "scalar traversal",
            StateOperation::Set {
                path: vec!["scalar".into(), "child".into()],
                value: serde_json::json!(1),
            },
        ),
        (
            "array traversal",
            StateOperation::Delete {
                path: vec!["array".into(), "0".into()],
            },
        ),
    ] {
        assert!(
            apply_state_operations(&current, &[operation]).is_err(),
            "{label} is refused"
        );
        assert_eq!(
            current["group"]["right"], 2,
            "{label}: input stays unchanged"
        );
    }

    let invalid_tail = vec![
        StateOperation::Set {
            path: vec!["would_land".into()],
            value: serde_json::json!(true),
        },
        StateOperation::Set {
            path: vec!["scalar".into(), "blocked".into()],
            value: serde_json::json!(true),
        },
    ];
    assert!(apply_state_operations(&current, &invalid_tail).is_err());
    assert!(
        current.get("would_land").is_none(),
        "invalid batch exposes no prefix"
    );
    assert!(
        apply_state_operations(&current, &[]).is_err(),
        "empty batch refused"
    );

    for malformed in [
        r#"{"op":"set","path":["x"]}"#,
        r#"{"op":"set","path":["x"],"value":1,"extra":true}"#,
        r#"{"op":"delete","path":["x"],"value":null}"#,
        r#"{"op":"replace","path":["x"],"value":1}"#,
    ] {
        assert!(
            serde_json::from_str::<StateOperation>(malformed).is_err(),
            "malformed wire operation refused: {malformed}"
        );
    }
}

/// UT-PAP-205 (traces to DET-PAP-162): the mechanical half of DD-130 — the
/// layer REQ-PAP-177 actually rests on, as distinct from the prompt rules
/// that only influence.
#[test]
fn ut_pap_205_editing_tools_cannot_rewrite_saved_state_and_a_rewrite_carries_it_across() {
    let stored = set_state_json("<h1>T</h1><p>Body</p>", r#"{"entered":"yes"}"#);
    let annotated = annotate(&stored);
    let state_id = outline(&annotated)
        .into_iter()
        .find(|i| i.tag == "script")
        .expect("the state element is in the outline")
        .id;

    // Refusal, for each op that would rewrite or remove it.
    for op in [
        EditOp::ReplaceElement {
            id: state_id.clone(),
            html: "<p>gone</p>".into(),
        },
        EditOp::AppendChild {
            id: state_id.clone(),
            html: "junk".into(),
        },
        EditOp::DeleteElement {
            id: state_id.clone(),
        },
    ] {
        let err = apply(&annotated, &op, false).expect_err("must be refused");
        assert_eq!(err, ToolError::ProtectedElement, "for {op:?}");
        let message = err.to_string();
        assert!(
            message.contains("read_element") && message.contains("papyrus.state"),
            "a refusal a model cannot act on produces a retry loop: {message}"
        );
    }

    // Permitted neighbours: they place a sibling and touch nothing.
    for op in [
        EditOp::InsertBefore {
            id: state_id.clone(),
            html: "<p>before</p>".into(),
        },
        EditOp::InsertAfter {
            id: state_id.clone(),
            html: "<p>after</p>".into(),
        },
    ] {
        let out = apply(&annotated, &op, false).expect("a sibling insert is allowed");
        assert_eq!(
            state_json(&out).as_deref(),
            Some(r#"{"entered":"yes"}"#),
            "the state element is untouched by {op:?}"
        );
    }

    // Ordinary edits still work in a body that contains state.
    let para = outline(&annotated)
        .into_iter()
        .find(|i| i.tag == "p")
        .expect("a paragraph")
        .id;
    let edited = apply(
        &annotated,
        &EditOp::ReplaceElement {
            id: para,
            html: "<p>Reworded</p>".into(),
        },
        false,
    )
    .expect("an ordinary edit is unaffected");
    assert!(edited.contains("Reworded"));
    assert_eq!(state_json(&edited).as_deref(), Some(r#"{"entered":"yes"}"#));

    // Carry-across: a regenerated body arrives with no state of its own.
    let replaced = apply(
        &annotated,
        &EditOp::ReplaceDocument {
            html: "<h1>Fresh</h1><p>All new</p>".into(),
        },
        false,
    )
    .expect("a whole-document rewrite is allowed");
    assert!(replaced.contains("All new"), "the rewrite landed");
    assert_eq!(
        state_json(&replaced).as_deref(),
        Some(r#"{"entered":"yes"}"#),
        "the reader's entries are not the author's to discard by rewriting a paragraph"
    );

    // Explicit discard stays expressible: a replacement carrying its own
    // state keeps it.
    let carried = apply(
        &annotated,
        &EditOp::ReplaceDocument {
            html: set_state_json("<h1>Fresh</h1>", r#"{"entered":"no"}"#),
        },
        false,
    )
    .expect("a replacement may bring its own state");
    assert_eq!(state_json(&carried).as_deref(), Some(r#"{"entered":"no"}"#));

    // Reading stays available — the write-back of issue #360 turns on it.
    let read = read_element(&annotated, &state_id).expect("state is readable");
    assert!(read.contains(r#"{"entered":"yes"}"#), "got {read}");
    assert!(
        outline(&annotated)
            .into_iter()
            .any(|i| i.preview.contains("[document state]")),
        "the outline names it so the model can find it"
    );
}

#[test]
fn ut_pap_205_javascript_state_access_has_one_mechanically_reviewable_form() {
    // CONFORMANCE: REQ-PAP-177 / UT-PAP-205
    // COUNTEREXAMPLE: A whole-snapshot setter, alias, computed access, wrong
    // arity, or direct state-element selector survives the deterministic check.
    for compliant in [
        r#"<script>
          const saved = papyrus /* deliberate trivia */ . state.get();
          papyrus.state.set('name', form.name.value);
          papyrus.state.set(['group', 'amount'], calculate(1, { rate: 2 }));
          papyrus.state.set('matcher', /a,b\/c/i);
          papyrus.state.set(`row-${index}`, { note: `value,${index}` });
          papyrus.state.delete(['group', 'obsolete']);
        </script>"#,
        r#"<script>const map = new Map(); map.set('unrelated', 1);</script>"#,
        r#"<script type="application/json">{"example":"papyrus.state.set(snapshot)"}</script>"#,
        r#"<script type="application/json" data-papyrus-state>{"name":"Ada"}</script>"#,
        r#"<script>
          document.documentElement.hasAttribute('data-papyrus-state-booting');
          document.querySelector('script[data-papyrus-state-runtime]');
          document.querySelector('script[xdata-papyrus-state]');
        </script>"#,
        include_str!("../../../designs/aurora/components/checklist.html"),
        include_str!("../../../designs/editorial/components/checklist.html"),
        include_str!("../../../designs/nebula/components/checklist.html"),
        include_str!("../../../designs/prestige/components/checklist.html"),
    ] {
        assert_eq!(
            crate::javascript_state::violation(compliant),
            None,
            "valid authored JavaScript was refused: {compliant}"
        );
    }

    for (noncompliant, finding) in [
        (
            "<script>papyrus.state.set(snapshot)</script>",
            "set(path, value)",
        ),
        (
            "<script>const state = papyrus.state; state.set('x', 1)</script>",
            "direct call",
        ),
        (
            "<script>papyrus.state['set']('x', 1)</script>",
            "direct call",
        ),
        (
            "<script>papyrus['state'].set('x', 1)</script>",
            "direct call",
        ),
        ("<script>papyrus.state.get(1)</script>", "get()"),
        ("<script>papyrus.state.delete('x', 2)</script>", "delete(path)"),
        (
            "<script>papyrus.state.reset()</script>",
            "papyrus.state.get(), papyrus.state.set(path, value), or papyrus.state.delete(path)",
        ),
        (
            "<script>document.querySelector('script[data-papyrus-state]').textContent='{}'</script>",
            "state element",
        ),
    ] {
        let message = crate::javascript_state::violation(noncompliant)
            .unwrap_or_else(|| panic!("violation passed: {noncompliant}"));
        assert!(message.contains("script 1"), "finding is located: {message}");
        assert!(message.contains(finding), "finding is actionable: {message}");
    }
}

// CONFORMANCE: REQ-PAP-020 / UT-PAP-018
// COUNTEREXAMPLE: a model-created unclosed paragraph panics during read_element,
// or marker-like document comments cause a successful read of unrelated bytes.
#[test]
fn ut_pap_018_read_boundaries_reject_missing_closers_without_panicking() {
    for body in [
        "<p>first<p>next",
        "<section><p>first</p>",
        "<table><tr><td>first",
    ] {
        let annotated = annotate(body);
        let before = annotated.clone();
        let id = outline(&annotated)[0].id.clone();
        assert!(
            matches!(read_element(&annotated, &id), Err(ToolError::BadArguments(message)) if message.contains("closing tag"))
        );
        assert_eq!(annotated, before);
        assert!(
            matches!(read_element(&annotated, "missing"), Err(ToolError::UnknownId(id)) if id == "missing")
        );
    }
    for fragment in [
        "<p>first<!--papyrus-cap-end--><!--papyrus-read-0-end--><!--papyrus-read-1-start-->last</p>",
        r#"<img src="test.png">"#,
        "<section><p>nested</p></section>",
        "<script>const x = '<!--papyrus-cap-end-->';</script>",
    ] {
        let body = format!("<!--papyrus-cap-start-->outside<!--papyrus-cap-end-->{fragment}<p>after</p>");
        let annotated = annotate(&anchor(&body));
        let before = annotated.clone();
        let id = outline(&annotated)[0].id.clone();
        assert_eq!(read_element(&annotated, &id).unwrap(), fragment);
        assert_eq!(annotated, before);
    }
}

// CONFORMANCE: REQ-PAP-022 / UT-PAP-641
// COUNTEREXAMPLE: a retained multiline model target is parsed as selector
// source, panics the server, loses an earlier edit, or selects injected syntax.
#[test]
fn ut_pap_641_model_element_ids_are_opaque_and_recoverable() {
    let annotated = anchor(&annotate(
        "<h1>Original</h1><p>Keep me</p><script>const n = 1;</script>",
    ));
    let retained_bonsai_shape = "papyrus-id-3\n</div>\n<tool_call>{\"name\":\"insert_after\",\"arguments\":{\"id\":\"papyrus-id-2\"}}</tool_call>\n<section data-pid=\"injected\"]";
    let very_long = format!("{}\n[data-pid]", "x".repeat(16 * 1024));
    let hostile_ids = [
        "missing\nnext".to_string(),
        "missing\"quote".to_string(),
        "missing][data-pid".to_string(),
        "missing\"] , [data-pid=\"papyrus-id-1".to_string(),
        retained_bonsai_shape.to_string(),
        very_long,
    ];

    for hostile in &hostile_ids {
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            read_element(&annotated, hostile)
        }));
        assert!(read.is_ok(), "hostile read id unwound: {hostile:?}");
        assert!(
            matches!(read.unwrap(), Err(ToolError::UnknownId(id)) if id == *hostile),
            "hostile read id did not return UnknownId: {hostile:?}"
        );
        let operations = [
            EditOp::ReplaceElement {
                id: hostile.clone(),
                html: "<h1>bad</h1>".into(),
            },
            EditOp::InsertBefore {
                id: hostile.clone(),
                html: "<p>bad</p>".into(),
            },
            EditOp::InsertAfter {
                id: hostile.clone(),
                html: "<p>bad</p>".into(),
            },
            EditOp::AppendChild {
                id: hostile.clone(),
                html: "<span>bad</span>".into(),
            },
            EditOp::DeleteElement {
                id: hostile.clone(),
            },
            EditOp::EditScript {
                id: hostile.clone(),
                edits: vec![ScriptReplacement {
                    old_code: "const n = 1;".into(),
                    new_code: "const n = 2;".into(),
                }],
            },
        ];
        for operation in operations {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                apply(&annotated, &operation, false)
            }));
            assert!(result.is_ok(), "hostile id unwound: {hostile:?}");
            assert!(
                matches!(result.unwrap(), Err(ToolError::UnknownId(id)) if id == *hostile),
                "hostile id did not return UnknownId: {hostile:?}"
            );
            assert_eq!(
                plain(&annotated),
                "<h1>Original</h1><p>Keep me</p><script>const n = 1;</script>"
            );
        }
    }

    let heading = pid_of(&annotated, "h1", "Original");
    let recovered = apply(
        &annotated,
        &EditOp::ReplaceElement {
            id: heading,
            html: "<h1>Recovered</h1>".into(),
        },
        false,
    )
    .expect("a valid follow-up edit remains usable");
    assert_eq!(
        plain(&recovered),
        "<h1>Recovered</h1><p>Keep me</p><script>const n = 1;</script>"
    );
}

/// REQ-PAP-386 / DET-PAP-381 (issues #1484, #1515): the reader-access tool
/// opens any part, slices or not, and changes all named elements or none.
#[test]
fn ut_pap_915_set_reader_access_refusals_name_what_is_missing() {
    // CONFORMANCE: REQ-PAP-386 / UT-PAP-915
    // COUNTEREXAMPLE: opening a part without slices is refused, or one
    // unknown id among known ones changes part of the document.
    let annotated = annotate("<table><tr><td>Layout</td><td>12</td></tr></table>");
    let ids: Vec<String> = outline(&annotated)
        .into_iter()
        .filter(|item| item.tag == "td")
        .map(|item| item.id)
        .collect();
    assert_eq!(ids.len(), 2);
    let call = |arguments: serde_json::Value| crate::llm::ToolCall {
        id: "c".into(),
        name: "set_reader_access".into(),
        arguments,
        meta: None,
    };
    // Issue #1515: before, this was refused ("opening needs the papyrus.state
    // keys"), so no model could open a plain cell or paragraph.
    let no_slices = crate::authoring::model_tools::execution::set_reader_access(
        &annotated,
        &call(serde_json::json!({"ids":[ids[1]],"open":true})),
    );
    let opened = no_slices.new_body.expect("a cell opens without slices");
    assert_eq!(opened.matches(r#"data-papyrus-open="""#).count(), 1);
    assert!(
        no_slices.result_text.starts_with("ok:"),
        "{}",
        no_slices.result_text
    );
    let partial = crate::authoring::model_tools::execution::set_reader_access(
        &annotated,
        &call(serde_json::json!({"ids":[ids[1], "p-999"],"open":true,"slices":["hours"]})),
    );
    assert!(
        partial.new_body.is_none(),
        "one unknown id refuses the whole call"
    );
    let both = crate::authoring::model_tools::execution::set_reader_access(
        &annotated,
        &call(serde_json::json!({"ids":[ids[0], ids[1]],"open":true,"slices":["items hours"]})),
    );
    let body = both.new_body.expect("both opened");
    assert_eq!(
        body.matches(r#"data-papyrus-open="items hours""#).count(),
        2
    );
    let locked = crate::authoring::model_tools::execution::set_reader_access(
        &body,
        &call(serde_json::json!({"ids":[ids[0]],"open":false})),
    );
    let locked_body = locked.new_body.expect("locked");
    assert_eq!(locked_body.matches("data-papyrus-open").count(), 1);
    assert_eq!(locked_body.matches("data-papyrus-locked").count(), 1);

    let with_script = annotate("<p>Doc</p><script>const vat = 8.1;</script>");
    let script_id = outline(&with_script)
        .into_iter()
        .find(|item| item.tag == "script")
        .map(|item| item.id)
        .expect("script id");
    let locked_script = crate::authoring::model_tools::execution::set_reader_access(
        &with_script,
        &call(serde_json::json!({"ids":[script_id],"open":false})),
    );
    let script_body = locked_script.new_body.expect("script locked");
    assert!(script_body.contains("<script") && script_body.contains("data-papyrus-locked"));
}

/// UT-PAP-988 (DET-PAP-409, issue #1533): `set_document_state` records valid
/// operations as turn state, leaves the working body alone, and refuses the rest.
#[test]
fn ut_pap_988_set_document_state_records_turn_state_and_refuses_the_rest() {
    // CONFORMANCE: REQ-PAP-406 / UT-PAP-988
    // COUNTEREXAMPLE: The tool edits the body's state element (which the
    // commit would overwrite), accepts a malformed operation, or is offered
    // to helpers.
    use crate::authoring::model_tools::execution::run_set_document_state;
    use crate::authoring::model_tools::{helper_tool_specs, tool_specs};
    let spec = tool_specs()
        .into_iter()
        .find(|spec| spec.name == "set_document_state")
        .expect("the document catalogue offers set_document_state");
    let items = &spec.parameters["properties"]["operations"]["items"];
    assert_eq!(
        items["properties"]["op"]["enum"],
        serde_json::json!(["set", "delete"])
    );
    assert_eq!(
        spec.parameters["required"],
        serde_json::json!(["operations"])
    );
    assert!(!helper_tool_specs()
        .iter()
        .any(|spec| spec.name == "set_document_state"));
    assert!(crate::authoring::live_document_mutation_effect(
        "set_document_state"
    ));

    let working = annotate(
        "<p>Course</p><script type=\"application/json\" data-papyrus-state>{\"title\":\"Course\",\"answers\":{\"q1\":\"b\"}}</script>",
    );
    let call = |arguments: serde_json::Value| crate::llm::ToolCall {
        id: "c".into(),
        name: "set_document_state".into(),
        arguments,
        meta: None,
    };
    let mut recorded = Vec::new();
    let ok = run_set_document_state(
        &call(serde_json::json!({ "operations": [
            { "op": "set", "path": ["cme", "submitted"], "value": "2026-11-12" },
            { "op": "set", "path": ["cme", "points"], "value": 2 }
        ] })),
        true,
        &working,
        &mut recorded,
    );
    assert!(ok.starts_with("ok:"), "{ok}");
    assert_eq!(
        recorded,
        vec![
            StateOperation::Set {
                path: vec!["cme".into(), "submitted".into()],
                value: serde_json::json!("2026-11-12")
            },
            StateOperation::Set {
                path: vec!["cme".into(), "points".into()],
                value: serde_json::json!(2)
            },
        ]
    );

    let mut too_many = Vec::new();
    for _ in 0..33 {
        too_many.push(serde_json::json!({ "op": "delete", "path": ["x"] }));
    }
    for (arguments, reason) in [
        (serde_json::json!({ "operations": [] }), "at least one"),
        (serde_json::json!({ "operations": too_many }), "at most 32"),
        (serde_json::json!({}), "operations must be a list"),
        (
            serde_json::json!({ "operations": [{ "op": "replace", "path": ["x"], "value": 1 }] }),
            "operation 1",
        ),
        (
            serde_json::json!({ "operations": [{ "op": "delete", "path": ["x"], "extra": true }] }),
            "operation 1",
        ),
        (
            serde_json::json!({ "operations": [{ "op": "set", "path": [], "value": 1 }] }),
            "at least one key",
        ),
        (
            serde_json::json!({ "operations": [{ "op": "set", "path": ["title", "x"], "value": 1 }] }),
            "non-object",
        ),
    ] {
        let refused =
            run_set_document_state(&call(arguments.clone()), true, &working, &mut recorded);
        assert!(refused.starts_with("error:"), "{arguments}: {refused}");
        assert!(refused.contains(reason), "{arguments}: {refused}");
        assert_eq!(
            recorded.len(),
            2,
            "a refused call records nothing: {arguments}"
        );
    }
    // A content conversation is not a document's own conversation.
    let elsewhere = run_set_document_state(
        &call(serde_json::json!({ "operations": [{ "op": "delete", "path": ["x"] }] })),
        false,
        &working,
        &mut recorded,
    );
    assert!(elsewhere.starts_with("error:"), "{elsewhere}");
    assert_eq!(recorded.len(), 2);

    // OpenAI strict mode sends `"value": null` with a delete; it is accepted.
    let mut strict = Vec::new();
    let strict_delete = run_set_document_state(
        &call(
            serde_json::json!({ "operations": [{ "op": "delete", "path": ["answers"], "value": null }] }),
        ),
        true,
        &working,
        &mut strict,
    );
    assert!(strict_delete.starts_with("ok:"), "{strict_delete}");
    assert_eq!(
        strict,
        vec![StateOperation::Delete {
            path: vec!["answers".into()]
        }]
    );

    // A second call appends, checked against the earlier operations.
    let second = run_set_document_state(
        &call(serde_json::json!({ "operations": [{ "op": "delete", "path": ["answers", "q1"] }] })),
        true,
        &working,
        &mut recorded,
    );
    assert!(second.starts_with("ok:"), "{second}");
    assert_eq!(recorded.len(), 3);
    assert_eq!(
        recorded[2],
        StateOperation::Delete {
            path: vec!["answers".into(), "q1".into()]
        }
    );
    let after_set = run_set_document_state(
        &call(
            serde_json::json!({ "operations": [{ "op": "set", "path": ["cme", "points", "x"], "value": 1 }] }),
        ),
        true,
        &working,
        &mut recorded,
    );
    assert!(
        after_set.contains("non-object"),
        "earlier operations are applied first: {after_set}"
    );
    assert_eq!(recorded.len(), 3);
    let _ = apply_state_operations;
}
