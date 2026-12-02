//! Checked byte-preserving element reads (DET-PAP-018).
use super::*;

/// DET-PAP-018: outer HTML of the element with the given id, ids stripped.
pub fn read_element(annotated: &str, id: &str) -> Result<String, ToolError> {
    // DET-PAP-018: document bytes must never impersonate capture boundaries.
    let mut nonce = 0usize;
    let (cap_start, cap_end) = loop {
        let start = format!("<!--papyrus-read-{nonce}-start-->");
        let end = format!("<!--papyrus-read-{nonce}-end-->");
        if !annotated.contains(&start) && !annotated.contains(&end) {
            break (start, end);
        }
        nonce += 1;
    };
    let target_id = id.to_string();
    let found = RefCell::new(false);
    let wrapped = rewrite_str(
        annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-pid]",
            |el: &mut Element| {
                if el.get_attribute(PID_ATTR).as_deref() != Some(target_id.as_str()) {
                    return Ok(());
                }
                *found.borrow_mut() = true;
                el.before(&cap_start, ContentType::Html);
                el.after(&cap_end, ContentType::Html);
                Ok(())
            }
        )),
    )
    .map_err(|e| ToolError::BadArguments(e.to_string()))?;
    if !*found.borrow() {
        return Err(ToolError::UnknownId(id.to_string()));
    }
    let boundary_error = || {
        ToolError::BadArguments(format!(
        "cannot isolate element '{id}': its closing tag is absent; inspect get_outline and repair the markup with native editing tools before reading it again"
    ))
    };
    let start = wrapped.find(&cap_start).ok_or_else(boundary_error)? + cap_start.len();
    let end = wrapped[start..].find(&cap_end).ok_or_else(boundary_error)? + start;
    // DET-PAP-138: anchors come out too. The model must neither see one nor be
    // able to invent one — `apply` carries the original's anchor onto whatever
    // comes back, which is what keeps a rewritten paragraph the same passage.
    Ok(strip_anchors(&strip(&wrapped[start..end])))
}

#[cfg(test)]
mod paged_tests {
    use crate::llm::ToolCall;
    use crate::tools::{annotate, outline, READ_BUDGET};

    fn run(name: &str, arguments: serde_json::Value, annotated: &str) -> String {
        let call = ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments,
            meta: None,
        };
        crate::authoring::dispatch(&call, annotated, false, &[], &[], &Default::default())
            .result_text
    }

    #[test]
    fn ut_pap_996_outline_and_element_reads_are_paged_and_complete() {
        // CONFORMANCE: REQ-PAP-162 / UT-PAP-996
        // COUNTEREXAMPLE: the outline or an element comes back whole beyond
        // the budget, a part skips or repeats an element or byte, or a cut
        // splits a UTF-8 character.
        let paragraphs: String = (0..6_000)
            .map(|i| format!("<p>paragraph {i} of the long chapter</p>"))
            .collect();
        let big = "Grüße € ".repeat(30_000); // ~330 KiB, multibyte
        let body = format!("<section>{paragraphs}</section><p>{big}</p>");
        let annotated = annotate(&body);
        let items = outline(&annotated);

        // The outline, followed part by part, lists every element once, in order.
        // Issue #1687 (REQ-PAP-414): the first part is the overview; its
        // opening lines start the listing and its closing line names the id
        // to continue after.
        let overview = run("get_outline", serde_json::json!({}), &annotated);
        assert!(
            overview.starts_with("Overview of a long document: "),
            "{overview}"
        );
        assert!(overview.len() <= crate::tools::OVERVIEW_BUDGET);
        let opening: Vec<&str> = overview
            .split("\nOpening:\n")
            .nth(1)
            .unwrap()
            .lines()
            .collect();
        let (closing, shown) = opening.split_last().unwrap();
        let mut seen: Vec<String> = shown
            .iter()
            .map(|line| line.split_whitespace().next().unwrap().to_string())
            .collect();
        let continue_id = closing
            .split("after=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        assert_eq!(Some(continue_id), seen.last().map(String::as_str));
        let mut after: Option<String> = Some(continue_id.to_string());
        let mut parts = 1;
        loop {
            let args = match &after {
                Some(id) => serde_json::json!({ "after": id }),
                None => serde_json::json!({}),
            };
            let part = run("get_outline", args, &annotated);
            assert!(!part.starts_with("error:"), "{part}");
            parts += 1;
            let mut lines: Vec<&str> = part.lines().collect();
            let hint = lines
                .last()
                .filter(|line| line.starts_with('…'))
                .map(|line| line.to_string());
            if hint.is_some() {
                lines.pop();
            }
            assert!(
                lines.join("\n").len() <= READ_BUDGET,
                "part {parts} is {} bytes",
                part.len()
            );
            seen.extend(
                lines
                    .iter()
                    .map(|line| line.split_whitespace().next().unwrap().to_string()),
            );
            match hint {
                Some(hint) => {
                    let id = hint
                        .split("after=\"")
                        .nth(1)
                        .unwrap()
                        .split('"')
                        .next()
                        .unwrap();
                    assert_eq!(Some(id), seen.last().map(String::as_str));
                    assert!(
                        hint.contains(&format!("… {} more elements", items.len() - seen.len())),
                        "{hint}"
                    );
                    after = Some(id.to_string());
                }
                None => break,
            }
        }
        assert!(
            parts >= 3,
            "a 6,002-element outline needs several parts: {parts}"
        );
        assert_eq!(
            seen,
            items.iter().map(|item| item.id.clone()).collect::<Vec<_>>()
        );
        let unknown = run(
            "get_outline",
            serde_json::json!({"after": "p999999"}),
            &annotated,
        );
        assert!(
            unknown.starts_with("error:") && unknown.contains("p999999"),
            "{unknown}"
        );

        // The large element comes in parts that rebuild it exactly.
        let big_id = &items.last().unwrap().id;
        let projected =
            crate::doc_images::substitute(&super::read_element(&annotated, big_id).unwrap());
        assert!(projected.len() > 4 * READ_BUDGET);
        let mut rebuilt = String::new();
        let mut offset = 0usize;
        loop {
            let part = run(
                "read_element",
                serde_json::json!({"id": big_id, "offset": offset}),
                &annotated,
            );
            let (header, content) = part
                .split_once("\n\n")
                .expect("header, blank line, content");
            assert!(
                header.starts_with(&format!(
                    "Element {big_id} is {} bytes; this part is bytes {offset}–",
                    projected.len()
                )),
                "{header}"
            );
            assert!(content.len() <= READ_BUDGET);
            rebuilt.push_str(content);
            if header.ends_with("This is the last part.") {
                break;
            }
            let next: usize = header
                .split("offset=")
                .nth(1)
                .unwrap()
                .trim_end_matches(" for the next part.")
                .parse()
                .unwrap();
            assert_eq!(next, offset + content.len());
            offset = next;
        }
        assert_eq!(rebuilt, projected);

        // A small element is unchanged; an offset past the end is refused.
        let small = &items[1].id;
        assert_eq!(
            run("read_element", serde_json::json!({"id": small}), &annotated),
            crate::doc_images::substitute(&super::read_element(&annotated, small).unwrap())
        );
        let past = run(
            "read_element",
            serde_json::json!({"id": big_id, "offset": projected.len()}),
            &annotated,
        );
        assert!(
            past.starts_with("error:") && past.contains("past the end"),
            "{past}"
        );
    }
}
