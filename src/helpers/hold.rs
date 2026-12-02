//! Passage holds, tree overlap, and generation facts (DET-PAP-225).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use lol_html::html_content::Element;
use lol_html::{element, rewrite_str, RewriteStrSettings};
use serde_json::Value;

use crate::tools::{self, ANCHOR_ATTR};

/// DET-PAP-225: a held passage with no heartbeat for 90 seconds expires.
pub const HOLD_TTL: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassageNode {
    pub anchor: String,
    pub parent: Option<String>,
    pub depth: usize,
    pub order: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    pub job_id: String,
    pub helper_name: String,
    pub generation: u64,
    pub heartbeat: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct HoldGraph {
    /// Named targets only. Overlap checks also cover descendants.
    holds: HashMap<String, Hold>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldDenied {
    pub holder: String,
    pub reason: HoldDenyReason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HoldDenyReason {
    Occupied,
    UnknownPassage,
    MalformedAnchor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Author,
    Conductor,
    Helper(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassageGeneration {
    pub generation: u64,
    pub last_actor: Actor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedGeneration {
    pub generation: u64,
    pub last_actor: Actor,
    pub html: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadClass {
    DocumentRead,
    GenerationFact,
    PassageReread,
    Other,
}

impl HoldGraph {
    pub fn get(&self, anchor: &str) -> Option<&Hold> {
        self.holds.get(anchor)
    }

    pub fn holder_of(&self, body: &str, anchor: &str) -> Option<&Hold> {
        if let Some(hold) = self.holds.get(anchor) {
            return Some(hold);
        }
        let tree = anchor_tree(body);
        let ancestors = ancestors_of(&tree, anchor);
        for a in ancestors {
            if let Some(hold) = self.holds.get(&a) {
                return Some(hold);
            }
        }
        None
    }

    pub fn holds_for_job(&self, job_id: &str) -> Vec<String> {
        self.holds
            .iter()
            .filter(|(_, h)| h.job_id == job_id)
            .map(|(a, _)| a.clone())
            .collect()
    }

    pub fn release_job(&mut self, job_id: &str) -> Vec<String> {
        let keys: Vec<String> = self
            .holds
            .iter()
            .filter(|(_, h)| h.job_id == job_id)
            .map(|(a, _)| a.clone())
            .collect();
        for k in &keys {
            self.holds.remove(k);
        }
        keys
    }

    pub fn is_empty(&self) -> bool {
        self.holds.is_empty()
    }
}

/// DET-PAP-225: walk rendered elements in document order.
pub fn anchor_tree(body: &str) -> Vec<PassageNode> {
    let annotated = tools::annotate(body);
    let items = tools::outline(&annotated);
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut nodes = Vec::new();
    for item in items {
        if item.tag == "script" || item.tag == "style" || item.id.is_empty() {
            continue;
        }
        let Some(anchor) = pid_anchor(&annotated, &item.id) else {
            continue;
        };
        if !tools::valid_anchor(&anchor) {
            continue;
        }
        while stack.last().is_some_and(|(d, _)| *d >= item.depth) {
            stack.pop();
        }
        let parent = stack.last().map(|(_, a)| a.clone());
        stack.push((item.depth, anchor.clone()));
        nodes.push(PassageNode {
            anchor,
            parent,
            depth: item.depth,
            order: nodes.len(),
        });
    }
    nodes
}

fn pid_anchor(annotated: &str, id: &str) -> Option<String> {
    let sel = format!("[data-pid=\"{}\"]", css_escape(id));
    let found = std::cell::RefCell::new(None);
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            sel.as_str(),
            |el: &mut Element| {
                *found.borrow_mut() = el.get_attribute(ANCHOR_ATTR);
                Ok(())
            }
        )),
    );
    found.into_inner()
}

fn css_escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn outer_html(body: &str, anchor: &str) -> Option<String> {
    if !tools::valid_anchor(anchor) {
        return None;
    }
    const START: &str = "<!--papyrus-cap-start-->";
    const END: &str = "<!--papyrus-cap-end-->";
    let sel = format!("[{ANCHOR_ATTR}=\"{}\"]", css_escape(anchor));
    let found = std::cell::RefCell::new(false);
    let wrapped = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            sel.as_str(),
            |el: &mut Element| {
                *found.borrow_mut() = true;
                el.before(START, lol_html::html_content::ContentType::Html);
                el.after(END, lol_html::html_content::ContentType::Html);
                Ok(())
            }
        )),
    )
    .ok()?;
    if !*found.borrow() {
        return None;
    }
    let start = wrapped.find(START)? + START.len();
    let end = start + wrapped[start..].find(END)?;
    Some(wrapped[start..end].to_string())
}

fn ancestors_of(tree: &[PassageNode], anchor: &str) -> Vec<String> {
    let mut by_anchor: HashMap<&str, &PassageNode> = HashMap::new();
    for n in tree {
        by_anchor.insert(&n.anchor, n);
    }
    let mut out = Vec::new();
    let mut cur = by_anchor.get(anchor).and_then(|n| n.parent.as_deref());
    while let Some(p) = cur {
        out.push(p.to_string());
        cur = by_anchor.get(p).and_then(|n| n.parent.as_deref());
    }
    out
}

fn descendants_of(tree: &[PassageNode], anchor: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut walk = vec![anchor.to_string()];
    while let Some(cur) = walk.pop() {
        for n in tree {
            if n.parent.as_deref() == Some(cur.as_str()) {
                out.push(n.anchor.clone());
                walk.push(n.anchor.clone());
            }
        }
    }
    out
}

/// DET-PAP-225: true iff same passage or one is ancestor of the other.
pub fn tree_overlap(tree: &[PassageNode], a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    ancestors_of(tree, a).iter().any(|p| p == b) || ancestors_of(tree, b).iter().any(|p| p == a)
}

/// Take exclusive holds on `anchors` for `job_id`. Does not wait.
pub fn take_holds(
    graph: &mut HoldGraph,
    body: &str,
    job_id: &str,
    helper_name: &str,
    anchors: &[String],
    generations: &HashMap<String, ObservedGeneration>,
    now: Instant,
) -> Result<Vec<String>, HoldDenied> {
    let tree = anchor_tree(body);
    for anchor in anchors {
        if !tools::valid_anchor(anchor) {
            return Err(HoldDenied {
                holder: String::new(),
                reason: HoldDenyReason::MalformedAnchor,
            });
        }
        if !tree.iter().any(|n| n.anchor == *anchor) {
            return Err(HoldDenied {
                holder: String::new(),
                reason: HoldDenyReason::UnknownPassage,
            });
        }
        if let Some(existing) = occupying(graph, &tree, anchor) {
            return Err(HoldDenied {
                holder: existing.helper_name.clone(),
                reason: HoldDenyReason::Occupied,
            });
        }
    }
    let mut taken = Vec::new();
    for anchor in anchors {
        let generation = generations.get(anchor).map(|g| g.generation).unwrap_or(0);
        graph.holds.insert(
            anchor.clone(),
            Hold {
                job_id: job_id.to_string(),
                helper_name: helper_name.to_string(),
                generation,
                heartbeat: now,
            },
        );
        taken.push(anchor.clone());
    }
    Ok(taken)
}

fn occupying<'a>(graph: &'a HoldGraph, tree: &[PassageNode], anchor: &str) -> Option<&'a Hold> {
    let mut covered = vec![anchor.to_string()];
    covered.extend(ancestors_of(tree, anchor));
    covered.extend(descendants_of(tree, anchor));
    for a in covered {
        if let Some(h) = graph.holds.get(&a) {
            return Some(h);
        }
    }
    None
}

pub fn heartbeat(graph: &mut HoldGraph, job_id: &str, now: Instant) {
    for hold in graph.holds.values_mut() {
        if hold.job_id == job_id {
            hold.heartbeat = now;
        }
    }
}

/// Expire holds whose heartbeat is older than 90 seconds. Returns expired job ids.
pub fn expire_holds(graph: &mut HoldGraph, now: Instant) -> Vec<String> {
    let stale: Vec<String> = graph
        .holds
        .iter()
        .filter(|(_, h)| {
            now.checked_duration_since(h.heartbeat)
                .is_some_and(|d| d >= HOLD_TTL)
        })
        .map(|(_, h)| h.job_id.clone())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    for job_id in &stale {
        graph.release_job(job_id);
    }
    stale
}

pub fn passage_generation(
    generations: &HashMap<String, ObservedGeneration>,
    anchor: &str,
) -> Result<PassageGeneration, HoldDenied> {
    if !tools::valid_anchor(anchor) {
        return Err(HoldDenied {
            holder: String::new(),
            reason: HoldDenyReason::MalformedAnchor,
        });
    }
    generations
        .get(anchor)
        .map(|g| PassageGeneration {
            generation: g.generation,
            last_actor: g.last_actor.clone(),
        })
        .ok_or(HoldDenied {
            holder: String::new(),
            reason: HoldDenyReason::UnknownPassage,
        })
}

pub fn observe_generations(
    generations: &mut HashMap<String, ObservedGeneration>,
    body: &str,
    actor: Actor,
) {
    let tree = anchor_tree(body);
    let mut seen = std::collections::HashSet::new();
    for node in &tree {
        seen.insert(node.anchor.clone());
        let html = outer_html(body, &node.anchor).unwrap_or_default();
        match generations.get_mut(&node.anchor) {
            Some(g) if g.html == html => {}
            Some(g) => {
                g.generation = g.generation.saturating_add(1);
                g.last_actor = actor.clone();
                g.html = html;
            }
            None => {
                generations.insert(
                    node.anchor.clone(),
                    ObservedGeneration {
                        generation: 0,
                        last_actor: actor.clone(),
                        html,
                    },
                );
            }
        }
    }
    generations.retain(|k, _| seen.contains(k));
}

/// DET-PAP-225 watchdog classification.
pub fn classify_tool(name: &str, arguments: &Value, last_miss_anchor: Option<&str>) -> ReadClass {
    if super::is_generation_fact_tool(name) {
        return ReadClass::GenerationFact;
    }
    if name == "read_element" {
        if let Some(miss) = last_miss_anchor {
            let id = arguments.get("id").and_then(Value::as_str);
            let anchor = arguments.get("anchor").and_then(Value::as_str);
            if id == Some(miss) || anchor == Some(miss) {
                return ReadClass::PassageReread;
            }
        }
        return ReadClass::DocumentRead;
    }
    if matches!(
        name,
        "get_outline" | "scroll_document" | "inspect_viewport" | "screenshot_document"
    ) {
        return ReadClass::DocumentRead;
    }
    ReadClass::Other
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools;

    const A: &str = "aaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccc";
    const D: &str = "dddddddddddddddd";

    fn family_body() -> String {
        format!(
            "<section data-papyrus-anchor=\"{A}\"><table data-papyrus-anchor=\"{B}\">\
             <tr><td data-papyrus-anchor=\"{C}\">cell</td></tr></table></section>\
             <p data-papyrus-anchor=\"{D}\">sib</p>"
        )
    }

    #[test]
    fn ut_pap_326_tree_overlap_is_ancestor_or_same() {
        // CONFORMANCE: REQ-PAP-241 / UT-PAP-326
        // COUNTEREXAMPLE: a cell hold is treated as disjoint from its table,
        // or sibling passages are treated as overlapping.
        let body = family_body();
        let tree = anchor_tree(&body);
        assert!(tree_overlap(&tree, A, B));
        assert!(tree_overlap(&tree, B, A));
        assert!(tree_overlap(&tree, A, C));
        assert!(tree_overlap(&tree, C, A));
        assert!(tree_overlap(&tree, B, C));
        assert!(tree_overlap(&tree, C, B));
        assert!(tree_overlap(&tree, A, A));
        assert!(!tree_overlap(&tree, A, D));
        assert!(!tree_overlap(&tree, B, D));
        assert!(!tree_overlap(&tree, C, D));
        let order: Vec<&str> = tree.iter().map(|n| n.anchor.as_str()).collect();
        assert_eq!(order, [A, B, C, D]);
        let with_pid = format!("<p data-pid=\"p9\" data-papyrus-anchor=\"{D}\">sib</p>");
        let tree_pid = anchor_tree(&with_pid);
        assert_eq!(tree_pid.len(), 1);
        assert_eq!(tree_pid[0].anchor, D);
        assert!(tools::valid_anchor(A));
    }

    #[test]
    fn ut_pap_327_hold_applies_or_proposes_never_waits() {
        // CONFORMANCE: REQ-PAP-241 / UT-PAP-327
        // COUNTEREXAMPLE: the second take blocks until the first releases,
        // or an expired hold stays exclusive.
        let body = family_body();
        let mut graph = HoldGraph::default();
        let gens = HashMap::new();
        let t0 = Instant::now();
        take_holds(
            &mut graph,
            &body,
            "job-w",
            "Writer",
            &[A.to_string()],
            &gens,
            t0,
        )
        .expect("first hold");
        let started = Instant::now();
        let denied = take_holds(
            &mut graph,
            &body,
            "job-t",
            "Tables",
            &[C.to_string()],
            &gens,
            Instant::now(),
        )
        .expect_err("descendant occupied");
        assert!(started.elapsed() < Duration::from_millis(10));
        assert_eq!(denied.reason, HoldDenyReason::Occupied);
        assert_eq!(denied.holder, "Writer");
        take_holds(
            &mut graph,
            &body,
            "job-p",
            "Pictures",
            &[D.to_string()],
            &gens,
            t0 + Duration::from_secs(1),
        )
        .expect("sibling");
        let expired = expire_holds(&mut graph, t0 + HOLD_TTL);
        assert!(expired.iter().any(|id| id == "job-w"));
        assert!(graph.get(A).is_none());
        assert!(graph.get(D).is_some(), "sibling hold is younger");
        graph.release_job("job-p");
        assert!(graph.get(D).is_none());
        let pid_denied = take_holds(
            &mut graph,
            &body,
            "job-x",
            "Writer",
            &["p9".to_string()],
            &gens,
            Instant::now(),
        )
        .expect_err("data-pid is not a passage identity");
        assert_eq!(pid_denied.reason, HoldDenyReason::MalformedAnchor);
    }

    #[test]
    fn ut_pap_331_generation_facts_are_not_stale_reads() {
        // CONFORMANCE: REQ-PAP-241 / UT-PAP-331
        // COUNTEREXAMPLE: a retired helper-writing tool increments
        // max_stale_reads the way get_outline does.
        assert_eq!(
            classify_tool("passage_generation", &Value::Null, None),
            ReadClass::Other
        );
        assert_eq!(
            classify_tool("heartbeat_hold", &Value::Null, None),
            ReadClass::Other
        );
        let args = serde_json::json!({ "anchor": A, "id": A });
        assert_eq!(
            classify_tool("read_element", &args, Some(A)),
            ReadClass::PassageReread
        );
        assert_eq!(
            classify_tool("get_outline", &Value::Null, None),
            ReadClass::DocumentRead
        );

        let mut stale = 0usize;
        for _ in 0..8 {
            let class = classify_tool("passage_generation", &Value::Null, None);
            if class == ReadClass::DocumentRead {
                stale += 1;
            }
        }
        let class = classify_tool("read_element", &args, Some(A));
        if class == ReadClass::DocumentRead {
            stale += 1;
        }
        assert_eq!(stale, 0, "generation facts must not count as stale reads");
        stale = 0;
        for _ in 0..2 {
            if classify_tool("get_outline", &Value::Null, None) == ReadClass::DocumentRead {
                stale += 1;
            }
        }
        assert!(stale >= 2);
    }
}
