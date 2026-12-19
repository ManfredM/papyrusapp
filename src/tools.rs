//! HTML editing toolset (SYS-PAP-012, DET-PAP-018): stable-id, HTML5-aware
//! editing built on the `lol_html` streaming rewriter (DD-011).
//!
//! Every element of the document is given an ephemeral `data-pid` id in a
//! working copy for the duration of a dialog turn; the model addresses any
//! element — at any depth, including a table row or cell — by that id, and the
//! id stays valid across the turn's edits. lol_html rewrites only the targeted
//! element and passes all other bytes through verbatim, so scripts and
//! untouched elements are preserved (REQ-PAP-022). Ids are stripped before the
//! document is saved.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use lol_html::html_content::{ContentType, Element};
use lol_html::{element, rewrite_str, text, RewriteStrSettings};

pub const PID_ATTR: &str = "data-pid";

/// DET-PAP-138: the durable passage anchor. Everything `PID_ATTR` is, this is
/// the opposite of: `data-pid` is transient addressing minted per edit round
/// and removed on the way out, while an anchor is minted once and belongs to
/// its element for as long as the element exists. Removing it is exactly what
/// left a frame-side stable lookup matching nothing, so [`strip`] must never
/// touch it (issue #312).
pub const ANCHOR_ATTR: &str = "data-papyrus-anchor";

/// 64 random bits as 16 lowercase hex. Sixteen characters rather than the 32
/// used for comment and envelope ids because this attribute lands on *every*
/// element of every document: over a body of ten thousand elements the
/// collision probability stays around 10^-12, far below anything else that can
/// go wrong in this path, and [`anchor`] re-mints a duplicate anyway.
fn mint_anchor() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("OS randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `value` is a well-formed anchor, used on the way in from markup
/// Papyrus did not write — pasted blocks, model output, a received document.
pub fn valid_anchor(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// DET-PAP-138: mint `data-papyrus-anchor` on every element that lacks one,
/// and re-mint any duplicate so a pasted block cannot take over the identity
/// of the block it was copied from. Idempotent: re-running leaves every
/// existing anchor byte-identical, which is what keeps publication a pure
/// function of the stored document (REQ-PAP-046).
///
/// A malformed anchor — anything Papyrus did not mint — is replaced rather
/// than trusted, so the resolver's "exactly one match" can never be defeated
/// by markup arriving from outside.
pub fn anchor(body: &str) -> String {
    let seen: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            // Rendered elements only. A `<script>` or `<style>` is not a
            // passage — nobody reads one, so nobody comments on one — and
            // anchoring them is not merely noise: `proof::PROOF_OPEN` matches
            // the reserved ledger `<script>` as an exact literal, so an
            // injected attribute silently defeated the check that refuses to
            // publish a document already carrying a proof marker. That check is
            // what REQ-PAP-055's soundness rests on (issue #312).
            "*:not(script):not(style)",
            |el: &mut Element| {
                let existing = el.get_attribute(ANCHOR_ATTR);
                let keep = existing.as_deref().is_some_and(|value| {
                    valid_anchor(value) && seen.borrow_mut().insert(value.to_string())
                });
                if !keep {
                    let mut fresh = mint_anchor();
                    while !seen.borrow_mut().insert(fresh.clone()) {
                        fresh = mint_anchor();
                    }
                    el.set_attribute(ANCHOR_ATTR, &fresh)
                        .expect("set_attribute cannot fail for a valid name");
                }
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| body.to_string())
}

/// DET-PAP-138: mint anchors on `body`, but first carry over the anchors of
/// `previous` for every element that is recognisably the same passage.
///
/// A body can arrive with no anchors at all — an importer, a client that did
/// not round-trip them, any writer that reconstructs the document. Minting
/// fresh ones there would make writing the same bytes twice produce different
/// output, which churns every anchor on every save: the version token would
/// move under a writer who changed nothing, and every comment in the document
/// would detach the next time its author pressed save. REQ-PAP-155 requires
/// anchors to survive *every round trip through the store*, and this is where
/// that is honoured.
///
/// An anchor is carried only onto an element with the same tag **and the same
/// normalized text**, consumed in document order. That deliberately refuses to
/// transplant identity: when a passage is deleted, the one after it does not
/// inherit its anchor and quietly acquire its comments — it mints a new one,
/// and the comment honestly reports the passage as removed. A passage whose
/// wording changed is likewise not matched here; it keeps its identity through
/// the paths that actually know an edit happened (`apply`'s carry-across, and a
/// client that returns the body it was given), which is where a rewrite is
/// distinguishable from a coincidence.
pub fn anchor_preserving(previous: &str, body: &str) -> String {
    if previous.trim().is_empty() {
        return anchor(body);
    }
    let previous_annotated = annotate(previous);
    let mut available: HashMap<(String, String), Vec<String>> = HashMap::new();
    for item in outline(&previous_annotated) {
        if let Some(value) = anchor_of(&previous_annotated, &item.id) {
            available
                .entry((item.tag.clone(), item.preview.clone()))
                .or_default()
                .push(value);
        }
    }
    // Consumed front-to-back so repeated identical passages keep their order.
    for queue in available.values_mut() {
        queue.reverse();
    }

    let annotated = annotate(body);
    let mut carried: HashMap<String, String> = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    for item in outline(&annotated) {
        if anchor_of(&annotated, &item.id).is_some() {
            continue;
        }
        if let Some(queue) = available.get_mut(&(item.tag.clone(), item.preview.clone())) {
            while let Some(value) = queue.pop() {
                if taken.insert(value.clone()) {
                    carried.insert(item.id.clone(), value);
                    break;
                }
            }
        }
    }

    let assigned = rewrite_str(
        &annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-pid]",
            |el: &mut Element| {
                if let Some(pid) = el.get_attribute(PID_ATTR) {
                    if let Some(value) = carried.get(&pid) {
                        el.set_attribute(ANCHOR_ATTR, value)
                            .expect("set_attribute cannot fail for a valid name");
                    }
                }
                Ok(())
            }
        )),
    )
    .unwrap_or(annotated);
    // Anything with no counterpart is genuinely new and is minted here.
    anchor(&strip(&assigned))
}

/// Anchors in document order. Diagnostics and tests only — nothing in the
/// product reads an anchor for meaning.
pub fn anchors(body: &str) -> Vec<String> {
    let found: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&found);
    let _ = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-papyrus-anchor]",
            move |el: &mut Element| {
                if let Some(value) = el.get_attribute(ANCHOR_ATTR) {
                    sink.borrow_mut().push(value);
                }
                Ok(())
            }
        )),
    );
    Rc::try_unwrap(found)
        .expect("no handler outlives the rewrite")
        .into_inner()
}

/// Put `value` on the outermost element of `fragment` unless it already
/// carries a well-formed anchor of its own.
fn set_first_anchor(fragment: &str, value: &str) -> String {
    let done = RefCell::new(false);
    rewrite_str(
        fragment,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*",
            |el: &mut Element| {
                let mut done = done.borrow_mut();
                if *done {
                    return Ok(());
                }
                *done = true;
                let has_own = el
                    .get_attribute(ANCHOR_ATTR)
                    .is_some_and(|value| valid_anchor(&value));
                if !has_own {
                    el.set_attribute(ANCHOR_ATTR, value)
                        .expect("set_attribute cannot fail for a valid name");
                }
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| fragment.to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutlineItem {
    pub id: String,
    pub tag: String,
    pub depth: usize,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptReplacement {
    pub old_code: String,
    pub new_code: String,
}

pub const MAX_SCRIPT_REPLACEMENTS: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub enum EditOp {
    ReplaceElement {
        id: String,
        html: String,
    },
    EditScript {
        id: String,
        edits: Vec<ScriptReplacement>,
    },
    InsertBefore {
        id: String,
        html: String,
    },
    InsertAfter {
        id: String,
        html: String,
    },
    AppendChild {
        id: String,
        html: String,
    },
    DeleteElement {
        id: String,
    },
    ReplaceDocument {
        html: String,
    },
    /// REQ-PAP-386 / DET-PAP-381 (issues #1484, #1515): open or lock one
    /// part with the rule the direct action uses, writing only
    /// `data-papyrus-open` and `data-papyrus-locked`.
    SetReaderAccess {
        id: String,
        open: bool,
        slices: Option<Vec<String>>,
    },
    /// DET-PAP-146: append after the last top-level element. Internal — used by
    /// `insert_image` when no anchor id exists yet (an empty or structureless
    /// document); not advertised as a model tool of its own.
    AppendDocument {
        html: String,
    },
}

#[derive(Debug, PartialEq)]
pub enum ToolError {
    UnknownId(String),
    BadArguments(String),
    /// A fragment is structurally invalid in the position it targets — either a
    /// parent-only element placed outside its parent, or the wrong kind of
    /// element placed where HTML requires a specific one (e.g. a `<p>` where a
    /// `<tr>` is required). REQ-PAP-022.
    OrphanedFragment {
        got: String,
        expected: String,
    },
    /// DET-PAP-162: the op addresses the declared state element. This is the
    /// layer REQ-PAP-177 actually rests on — the prompt rules only influence —
    /// so the refusal is mechanical and names a way forward, because a model
    /// told only *no* retries.
    ProtectedElement,
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolError::UnknownId(id) => {
                write!(
                    f,
                    "no element has id '{id}' — call get_outline for current ids"
                )
            }
            ToolError::BadArguments(m) => write!(f, "bad tool arguments: {m}"),
            ToolError::OrphanedFragment { got, expected } => write!(
                f,
                "a <{got}> is not valid here — this position needs {expected}. \
                 To edit a table/list, replace_element on a row/cell/item by its id, or \
                 append_child a <tr>/<li> into the container's id."
            ),
            ToolError::ProtectedElement => write!(
                f,
                "that element holds the document's saved state — the values the reader \
                 entered. It is written by the document's own scripts through \
                 papyrus.state.set(), never by an editing tool. You can read it with \
                 read_element to see what was entered; to change what the document \
                 stores, edit the script that writes it."
            ),
        }
    }
}

/// DET-PAP-159: the declared state element's marker attribute. State is
/// *content* (DD-128) — one `<script type="application/json"
/// data-papyrus-state>` in the body — because every other location fails the
/// criterion SREQ-PAP-004 already carried about opening the file in a plain
/// browser, and browser storage was never reachable from the canvas's opaque
/// origin in the first place.
pub const STATE_ATTR: &str = "data-papyrus-state";

// DET-PAP-159 / issue #1282: no constant bounds the state text. Its room is
// what the document maximum leaves after the rest of the body, measured by
// `DocumentStore::update_state` on the body a write would produce.

const STATE_CAP_START: &str = "/*papyrus-state-start*/";
const STATE_CAP_END: &str = "/*papyrus-state-end*/";

fn state_selector() -> String {
    format!("script[{STATE_ATTR}]")
}

/// DET-PAP-159: the raw JSON text the document carries, or `None` when it
/// carries no state element at all. Nothing here creates one.
pub fn state_json(body: &str) -> Option<String> {
    let found = RefCell::new(false);
    let wrapped = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            state_selector().as_str(),
            |el: &mut Element| {
                *found.borrow_mut() = true;
                el.prepend(STATE_CAP_START, ContentType::Html);
                el.append(STATE_CAP_END, ContentType::Html);
                Ok(())
            }
        )),
    )
    .ok()?;
    if !found.into_inner() {
        return None;
    }
    let start = wrapped.find(STATE_CAP_START)? + STATE_CAP_START.len();
    let end = wrapped[start..].find(STATE_CAP_END)? + start;
    Some(wrapped[start..end].to_string())
}

/// DET-PAP-159: escape the one sequence a JSON serializer will not. `</script>`
/// inside a string value would terminate the element from within its own
/// content, so every `<` becomes `<` — still valid JSON, parsing to the
/// identical value, and no longer able to close the element that holds it.
fn escape_for_script(json: &str) -> String {
    json.replace('<', "\\u003c")
}

/// DET-PAP-159: write `json` into the document's state element, inserting the
/// element as the body's *first* node when it does not exist yet. Rewritten in
/// place once present, so it never relocates and never appears twice.
///
/// First rather than last because of the reader outside Papyrus: there is no
/// injected helper there, so a document falls back to reading this element out
/// of its own DOM, and an element placed after the document's scripts has not
/// been parsed when they run.
///
/// Every byte outside the element passes through verbatim — that is the whole
/// claim of DD-129, and it is what lets this run against a stored body without
/// DD-019's prohibition on DOM read-back being touched.
pub fn set_state_json(body: &str, json: &str) -> String {
    let payload = escape_for_script(json);
    let found = RefCell::new(false);
    let written = payload.clone();
    let out = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            state_selector().as_str(),
            |el: &mut Element| {
                *found.borrow_mut() = true;
                el.set_inner_content(&written, ContentType::Html);
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| body.to_string());
    if found.into_inner() {
        return out;
    }
    format!("<script type=\"application/json\" {STATE_ATTR}>{payload}</script>{out}")
}

/// DET-PAP-159: remove the state element entirely. The explicit-discard path;
/// no ordinary edit reaches this.
pub fn strip_state(body: &str) -> String {
    rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            state_selector().as_str(),
            |el: &mut Element| {
                el.remove();
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| body.to_string())
}

/// DET-PAP-162: does `id` address the declared state element? The guard's
/// question, asked against the annotated working copy.
fn is_state_id(annotated: &str, id: &str) -> bool {
    let target_id = id.to_string();
    let found = RefCell::new(false);
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "script[data-papyrus-state][data-pid]",
            |el: &mut Element| {
                if el.get_attribute(PID_ATTR).as_deref() == Some(target_id.as_str()) {
                    *found.borrow_mut() = true;
                }
                Ok(())
            }
        )),
    );
    found.into_inner()
}

/// Tags HTML only permits inside a specific parent, with a human label of the
/// valid container(s) and a predicate matching those container tag names.
struct ParentOnly {
    tag: &'static str,
    context_label: &'static str,
    containers: &'static [&'static str],
}

const PARENT_ONLY: &[ParentOnly] = &[
    ParentOnly {
        tag: "tr",
        context_label: "table",
        containers: &["table", "thead", "tbody", "tfoot"],
    },
    ParentOnly {
        tag: "td",
        context_label: "tr",
        containers: &["tr"],
    },
    ParentOnly {
        tag: "th",
        context_label: "tr",
        containers: &["tr"],
    },
    ParentOnly {
        tag: "thead",
        context_label: "table",
        containers: &["table"],
    },
    ParentOnly {
        tag: "tbody",
        context_label: "table",
        containers: &["table"],
    },
    ParentOnly {
        tag: "tfoot",
        context_label: "table",
        containers: &["table"],
    },
    ParentOnly {
        tag: "caption",
        context_label: "table",
        containers: &["table"],
    },
    ParentOnly {
        tag: "colgroup",
        context_label: "table",
        containers: &["table"],
    },
    ParentOnly {
        tag: "col",
        context_label: "colgroup",
        containers: &["colgroup"],
    },
    ParentOnly {
        tag: "li",
        context_label: "ul, ol or menu",
        containers: &["ul", "ol", "menu"],
    },
    ParentOnly {
        tag: "dt",
        context_label: "dl",
        containers: &["dl"],
    },
    ParentOnly {
        tag: "dd",
        context_label: "dl",
        containers: &["dl"],
    },
    ParentOnly {
        tag: "option",
        context_label: "select or datalist",
        containers: &["select", "datalist", "optgroup"],
    },
    ParentOnly {
        tag: "optgroup",
        context_label: "select or datalist",
        containers: &["select", "datalist"],
    },
];

fn parent_only(tag: &str) -> Option<&'static ParentOnly> {
    let tag = tag.to_ascii_lowercase();
    PARENT_ONLY.iter().find(|p| p.tag == tag)
}

/// Strict containers: HTML permits only a fixed set of child element tags
/// inside these. Anything else (including a stray `<p>`) is invalid and would
/// be relocated by the browser. Returns the allowed direct child tags.
fn strict_children(tag: &str) -> Option<&'static [&'static str]> {
    match tag.to_ascii_lowercase().as_str() {
        "table" => Some(&["caption", "colgroup", "thead", "tbody", "tfoot", "tr"]),
        "thead" | "tbody" | "tfoot" => Some(&["tr"]),
        "tr" => Some(&["td", "th"]),
        "ul" | "ol" | "menu" => Some(&["li"]),
        "dl" => Some(&["dt", "dd", "div"]),
        "select" | "datalist" => Some(&["option", "optgroup"]),
        "optgroup" => Some(&["option"]),
        "colgroup" => Some(&["col"]),
        _ => None,
    }
}

/// First top-level element tag of a fragment (lowercased), if any.
fn fragment_top_tag(html: &str) -> Option<String> {
    let found = RefCell::new(None);
    let _ = rewrite_str(
        html,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*",
            |el: &mut Element| {
                let mut slot = found.borrow_mut();
                if slot.is_none() {
                    *slot = Some(el.tag_name().to_ascii_lowercase());
                }
                Ok(())
            }
        )),
    );
    found.into_inner()
}

/// DET-PAP-018: add `data-pid` to every element that lacks one. Re-running
/// keeps existing ids and only numbers new elements. Uses a global counter so
/// ids are unique even across re-annotation within a turn.
pub fn annotate(body: &str) -> String {
    annotate_from(body, 0).0
}

fn annotate_from(body: &str, start: usize) -> (String, usize) {
    let counter = RefCell::new(start);
    let out = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*:not([data-pid])",
            |el: &mut Element| {
                let mut c = counter.borrow_mut();
                *c += 1;
                el.set_attribute(PID_ATTR, &format!("p{}", *c))
                    .expect("set_attribute cannot fail for a valid name");
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| body.to_string());
    let n = counter.into_inner();
    (out, n)
}

#[path = "authoring/tools/identity.rs"]
mod identity;
use identity::{carry_replacement_id, reannotate};

/// DET-PAP-018: remove every `data-pid` attribute (invisible in saved docs).
pub fn strip(body: &str) -> String {
    rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-pid]",
            |el: &mut Element| {
                el.remove_attribute(PID_ATTR);
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| body.to_string())
}

/// REQ-PAP-162 / DET-PAP-018 (issue #1650): the most document text one
/// reading tool result or opening excerpt may carry. Larger reads come in
/// parts the model asks for, so nothing becomes unreachable.
pub const READ_BUDGET: usize = 64 * 1024;

/// The largest UTF-8 boundary at or below `index`.
pub fn floor_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// REQ-PAP-414 / DET-PAP-418 (issue #1687): the most bytes the first outline
/// part may hold. A longer listing starts with an overview, because reading
/// every paragraph's preview costs a local model about a minute per question.
pub const OVERVIEW_BUDGET: usize = 4096;

/// REQ-PAP-414 / DET-PAP-418 (issue #1687): the part budget of the edited
/// document's outline after the overview for a local model. A 64 KiB part
/// took Inkling 2 Mini about 80 seconds to read; 16 KiB takes about 15.
pub const LOCAL_PAGE_BUDGET: usize = 16 * 1024;

fn fits_within(
    items: &[OutlineItem],
    render: &impl Fn(usize, &OutlineItem) -> String,
    budget: usize,
) -> bool {
    let mut length = 0usize;
    for (index, item) in items.iter().enumerate() {
        length += render(index, item).len() + usize::from(index > 0);
        if length > budget {
            return false;
        }
    }
    true
}

fn heading_level(tag: &str) -> Option<u8> {
    match tag.as_bytes() {
        [b'h', level @ b'1'..=b'6'] => Some(level - b'0'),
        _ => None,
    }
}

/// DET-PAP-418: the overview of a long outline — counts, the headings with
/// their section sizes (within half the budget), the opening elements, and
/// how to go on. Always at most [`OVERVIEW_BUDGET`] bytes when the rendered
/// lines are; at least one opening line is always present.
pub fn outline_overview(
    items: &[OutlineItem],
    render: &impl Fn(usize, &OutlineItem) -> String,
) -> String {
    let headings: Vec<(usize, u8)> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| heading_level(&item.tag).map(|level| (index, level)))
        .collect();
    let mut out = format!(
        "Overview of a long document: {} elements, {} headings.",
        items.len(),
        headings.len()
    );
    if !headings.is_empty() {
        out.push_str("\nHeadings:");
        let half = OVERVIEW_BUDGET / 2;
        let mut shown = 0usize;
        for (position, &(index, level)) in headings.iter().enumerate() {
            let end = headings[position + 1..]
                .iter()
                .find(|&&(_, other)| other <= level)
                .map_or(items.len(), |&(next, _)| next);
            let line = format!(
                "\n{} — {} elements",
                render(index, &items[index]),
                end - index - 1
            );
            if out.len() + line.len() > half {
                break;
            }
            out.push_str(&line);
            shown += 1;
        }
        if shown < headings.len() {
            out.push_str(&format!("\n… {} more headings.", headings.len() - shown));
        }
    }
    out.push_str("\nOpening:");
    let closing_for = |id: &str| {
        format!(
            "\nUse find_in_document to find text, read_element to read an element, or get_outline with after=\"{id}\" to list everything in order."
        )
    };
    let mut last = 0usize;
    for (index, item) in items.iter().enumerate() {
        let line = format!("\n{}", render(index, item));
        if index > 0 && out.len() + line.len() + closing_for(&item.id).len() > OVERVIEW_BUDGET {
            break;
        }
        out.push_str(&line);
        last = index;
    }
    out.push_str(&closing_for(&items[last].id));
    out
}

/// One element's searchable strings: its visible text (which includes its
/// descendants' visible text), its own code (attributes, and the text it
/// holds inside a `script`, `style` or `template`), and its parent's index.
#[derive(Clone)]
struct ElementText {
    text: String,
    code: String,
    parent: Option<usize>,
}

/// Papyrus's own annotations are addressing, not content anyone searches for.
fn searchable_attribute(name: &str) -> bool {
    name != PID_ATTR && !name.starts_with("data-papyrus-")
}

/// The decoded, whitespace-collapsed text and code of every element, and
/// each element's parent index, in document order (one entry per outline
/// item). REQ-PAP-414 / DET-PAP-418 (issue #1713): code is kept apart from
/// the visible text and is never added to an ancestor's.
fn element_texts(annotated: &str) -> Vec<ElementText> {
    let entries: Rc<RefCell<Vec<ElementText>>> = Rc::new(RefCell::new(Vec::new()));
    let open: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    // Code and style text is not document text a reader could search for.
    let hidden = Rc::new(RefCell::new(0usize));
    let (el_entries, el_open, txt_entries, txt_open) =
        (entries.clone(), open.clone(), entries.clone(), open.clone());
    let (el_hidden, txt_hidden) = (hidden.clone(), hidden.clone());
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let tag = el.tag_name().to_ascii_lowercase();
                let parent = el_open.borrow().last().copied();
                let code = el
                    .attributes()
                    .iter()
                    .filter(|attr| searchable_attribute(&attr.name()))
                    .map(|attr| format!("{}=\"{}\" ", attr.name(), attr.value()))
                    .collect::<String>();
                let index = {
                    let mut entries = el_entries.borrow_mut();
                    // Element boundaries separate words in the enclosing text.
                    for &open in el_open.borrow().iter() {
                        entries[open].text.push(' ');
                    }
                    entries.push(ElementText {
                        text: String::new(),
                        code,
                        parent,
                    });
                    entries.len() - 1
                };
                if !is_void(&tag) {
                    el_open.borrow_mut().push(index);
                    let code = matches!(tag.as_str(), "script" | "style" | "template");
                    if code {
                        *el_hidden.borrow_mut() += 1;
                    }
                    let end_open = el_open.clone();
                    let end_hidden = el_hidden.clone();
                    let _ = el.on_end_tag(Box::new(move |_| {
                        end_open.borrow_mut().pop();
                        if code {
                            *end_hidden.borrow_mut() -= 1;
                        }
                        Ok(())
                    }));
                }
                Ok(())
            }))
            .append_element_content_handler(text!("*", move |t| {
                let chunk = t.as_str();
                if chunk.is_empty() {
                    return Ok(());
                }
                let mut entries = txt_entries.borrow_mut();
                if *txt_hidden.borrow() == 0 {
                    for &index in txt_open.borrow().iter() {
                        entries[index].text.push_str(chunk);
                    }
                } else if let Some(&innermost) = txt_open.borrow().last() {
                    // Code belongs to the element that holds it, only.
                    entries[innermost].code.push_str(chunk);
                }
                Ok(())
            })),
    );
    let entries = Rc::try_unwrap(entries)
        .map(|c| c.into_inner())
        .unwrap_or_else(|rc| rc.borrow().clone());
    let collapse = |raw: &str| {
        decode_entities(raw)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    entries
        .into_iter()
        .map(|entry| ElementText {
            text: collapse(&entry.text),
            code: collapse(&entry.code),
            parent: entry.parent,
        })
        .collect()
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let entity = tail[1..]
            .find(';')
            .filter(|&end| end <= 10)
            .map(|end| &tail[1..=end]);
        let decoded = entity.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        });
        match (entity, decoded) {
            (Some(name), Some(ch)) => {
                out.push(ch);
                rest = &tail[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The most matches `find_in_document` lists by default, and at most.
pub const FIND_DEFAULT_LIMIT: usize = 10;
pub const FIND_MAX_LIMIT: usize = 20;
const FIND_SNIPPET: usize = 160;

/// REQ-PAP-414 / DET-PAP-418 (issue #1687): the innermost elements whose text
/// contains `query` (case and spacing ignored), else those containing all of
/// its words, with a snippet around the first match. Read-only.
pub fn find_in_document(
    annotated: &str,
    query: &str,
    limit: Option<i64>,
) -> Result<String, String> {
    let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
    let length = query.chars().count();
    if length == 0 || length > 256 {
        return Err("query must be 1 to 256 characters of text".into());
    }
    let limit = limit
        .unwrap_or(FIND_DEFAULT_LIMIT as i64)
        .clamp(1, FIND_MAX_LIMIT as i64) as usize;
    let items = outline(annotated);
    let texts = element_texts(annotated);
    let lowered: Vec<String> = texts
        .iter()
        .map(|entry| entry.text.to_lowercase())
        .collect();
    let lowered_code: Vec<String> = texts
        .iter()
        .map(|entry| entry.code.to_lowercase())
        .collect();
    let needle = query.to_lowercase();
    let words: Vec<&str> = needle.split(' ').collect();
    // Visible text includes every descendant's, so only the innermost
    // matching element is kept; code is the element's own (issue #1713).
    let hits_for = |matches: &dyn Fn(&str) -> bool| -> Vec<(usize, bool)> {
        let visible: Vec<bool> = lowered.iter().map(|text| matches(text)).collect();
        let mut keep = visible.clone();
        for (index, &hit) in visible.iter().enumerate() {
            if !hit {
                continue;
            }
            let mut parent = texts[index].parent;
            while let Some(up) = parent {
                keep[up] = false;
                parent = texts[up].parent;
            }
        }
        (0..texts.len())
            .filter_map(|index| {
                if keep[index] {
                    Some((index, true))
                } else if matches(&lowered_code[index]) {
                    Some((index, false))
                } else {
                    None
                }
            })
            .collect()
    };
    let mut phrase = true;
    let mut hits = hits_for(&|text: &str| text.contains(&needle));
    if hits.is_empty() {
        phrase = false;
        hits = hits_for(&|text: &str| words.iter().all(|word| text.contains(word)));
    }
    if hits.is_empty() {
        return Ok(format!(
            "No element contains \"{query}\" or all of its words."
        ));
    }
    let mut out = String::new();
    if !phrase {
        out.push_str("No element contains the whole phrase; these contain all of its words.\n");
    }
    out.push_str(&format!("{} elements match \"{query}\".", hits.len()));
    for &(index, visible) in hits.iter().take(limit) {
        let (Some(item), entry) = (items.get(index), &texts[index]) else {
            continue;
        };
        let (text, lowered, label) = if visible {
            (&entry.text, &lowered[index], "")
        } else {
            (&entry.code, &lowered_code[index], "code: ")
        };
        let first = if phrase { needle.as_str() } else { words[0] };
        out.push_str(&format!(
            "\n{} <{}> {label}{}",
            item.id,
            item.tag,
            snippet(text, lowered, first)
        ));
    }
    if hits.len() > limit {
        out.push_str(&format!(
            "\n… {} more. Use a more specific query.",
            hits.len() - limit
        ));
    }
    Ok(out)
}

/// At most [`FIND_SNIPPET`] characters of `text` centred on the first match
/// of `needle` in its lowercase form, cut on character boundaries.
fn snippet(text: &str, lowered: &str, needle: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= FIND_SNIPPET {
        return text.to_string();
    }
    // Lowercasing can change byte lengths, so locate the match by characters.
    let at = lowered
        .find(needle)
        .map_or(0, |byte| lowered[..byte].chars().count())
        .min(chars.len());
    let room = FIND_SNIPPET - 2;
    let start = at
        .saturating_sub(room / 3)
        .min(chars.len().saturating_sub(room));
    let end = (start + room).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.extend(&chars[start..end]);
    if end < chars.len() {
        out.push('…');
    }
    out
}

/// DET-PAP-018 (issue #1650): one part of an outline listing — the lines for
/// the elements after `after`, while the part stays within [`READ_BUDGET`]
/// (always at least one line), then a note naming how many remain and the id
/// to continue after.
pub fn outline_page(
    items: &[OutlineItem],
    after: Option<&str>,
    render: impl Fn(usize, &OutlineItem) -> String,
) -> Result<String, String> {
    outline_page_within(items, after, READ_BUDGET, render)
}

/// REQ-PAP-414 / DET-PAP-418 (issue #1687): [`outline_page`] with a given
/// budget for parts after the overview; local models use
/// [`LOCAL_PAGE_BUDGET`].
pub fn outline_page_within(
    items: &[OutlineItem],
    after: Option<&str>,
    budget: usize,
    render: impl Fn(usize, &OutlineItem) -> String,
) -> Result<String, String> {
    let start = match after.filter(|id| !id.is_empty()) {
        None => {
            // REQ-PAP-414 / DET-PAP-418 (issue #1687): a listing that does not
            // fit the overview budget starts with an overview instead.
            if !fits_within(items, &render, OVERVIEW_BUDGET) {
                return Ok(outline_overview(items, &render));
            }
            0
        }
        Some(id) => {
            items.iter().position(|item| item.id == id).ok_or_else(|| {
                format!("no element has id '{id}' — pass an id from the previous get_outline part")
            })? + 1
        }
    };
    let mut out = String::new();
    let mut end = start;
    while end < items.len() {
        let line = render(end, &items[end]);
        let separator = usize::from(!out.is_empty());
        if end > start && out.len() + separator + line.len() > budget {
            break;
        }
        if separator == 1 {
            out.push('\n');
        }
        out.push_str(&line);
        end += 1;
    }
    if end < items.len() {
        out.push_str(&format!(
            "\n… {} more elements. Call get_outline with after=\"{}\" for the next part.",
            items.len() - end,
            items[end - 1].id
        ));
    }
    Ok(out)
}

/// DET-PAP-018 (issue #1650): one part of an element's projected HTML. An
/// element within [`READ_BUDGET`] read from the start comes back unchanged;
/// a larger one comes in consecutive parts behind a plain-text header naming
/// its size, the part's range and the offset of the next part.
pub fn element_page(id: &str, projected: &str, offset: usize) -> Result<String, String> {
    text_page(
        &format!("element '{id}'"),
        &format!("Element {id}"),
        projected,
        offset,
        |end| format!("Call read_element with id=\"{id}\" and offset={end} for the next part."),
    )
}

/// DET-PAP-018 / DET-PAP-227 (issues #1650, #1659): one part of a long text
/// read by a tool — an element's projected HTML or a helper's report. Text
/// within [`READ_BUDGET`] read from the start comes back unchanged; longer
/// text comes in consecutive parts, cut on character boundaries, behind a
/// plain-text header naming its size, the part's range and how to continue.
/// `subject` names the text in the past-the-end refusal, `heading` starts the
/// header and `next` says how to ask for the part starting at a byte offset.
pub fn text_page(
    subject: &str,
    heading: &str,
    text: &str,
    offset: usize,
    next: impl Fn(usize) -> String,
) -> Result<String, String> {
    if offset == 0 && text.len() <= READ_BUDGET {
        return Ok(text.to_string());
    }
    if offset >= text.len() {
        return Err(format!(
            "offset {offset} is past the end of {subject} ({} bytes)",
            text.len()
        ));
    }
    let start = floor_boundary(text, offset);
    let mut end = floor_boundary(text, start + READ_BUDGET);
    if end == start {
        end = text[start..]
            .char_indices()
            .nth(1)
            .map_or(text.len(), |(i, _)| start + i);
    }
    let next = if end < text.len() {
        next(end)
    } else {
        "This is the last part.".to_string()
    };
    Ok(format!(
        "{heading} is {} bytes; this part is bytes {start}–{end}. {next}\n\n{}",
        text.len(),
        &text[start..end]
    ))
}

/// DET-PAP-018: outline of the annotated body — id, tag, depth, text preview.
pub fn outline(annotated: &str) -> Vec<OutlineItem> {
    let items: Rc<RefCell<Vec<OutlineItem>>> = Rc::new(RefCell::new(Vec::new()));
    let depth = Rc::new(RefCell::new(0usize));
    let el_items = items.clone();
    let el_depth = depth.clone();
    let txt_items = items.clone();
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let id = el.get_attribute(PID_ATTR).unwrap_or_default();
                let tag = el.tag_name().to_ascii_lowercase();
                let d = *el_depth.borrow();
                // REQ-PAP-162: an image element's preview is its handle plus
                // its alt text, so the handle insert_image reports is the
                // handle the next outline shows — no read_element round trip.
                // DET-PAP-162: name the state element in the outline. The model
                // must be able to *find* it in order to read what the reader
                // entered — the write-back of issue #360 turns on exactly that
                // — while DET-PAP-162's refusal is what stops it doing more.
                let preview = if tag == "script" && el.has_attribute(STATE_ATTR) {
                    "[document state] ".to_string()
                } else if tag == "img" {
                    let alt = el.get_attribute("alt").unwrap_or_default();
                    match el.get_attribute("src") {
                        Some(src)
                            if src.starts_with("data:")
                                && src.len() > crate::doc_images::PLACEHOLDER_THRESHOLD =>
                        {
                            format!(
                                "[{}{}] {alt} ",
                                crate::doc_images::PLACEHOLDER_SCHEME,
                                crate::doc_images::handle_of(&src)
                            )
                        }
                        _ => format!("{alt} "),
                    }
                } else {
                    String::new()
                };
                el_items.borrow_mut().push(OutlineItem {
                    id,
                    tag: tag.clone(),
                    depth: d,
                    preview,
                });
                // Void elements have no end tag; they don't nest.
                if !is_void(&tag) {
                    *el_depth.borrow_mut() += 1;
                    let end_depth = el_depth.clone();
                    let _ = el.on_end_tag(Box::new(move |_| {
                        *end_depth.borrow_mut() -= 1;
                        Ok(())
                    }));
                }
                Ok(())
            }))
            .append_element_content_handler(text!("*", move |t| {
                let chunk = t.as_str();
                if !chunk.trim().is_empty() {
                    let mut items = txt_items.borrow_mut();
                    if let Some(last) = items.last_mut() {
                        if last.preview.len() < 80 {
                            last.preview.push_str(chunk.trim());
                            last.preview.push(' ');
                        }
                    }
                }
                Ok(())
            })),
    );
    let mut out = Rc::try_unwrap(items)
        .map(|c| c.into_inner())
        .unwrap_or_else(|rc| rc.borrow().clone());
    for it in &mut out {
        let collapsed = it.preview.split_whitespace().collect::<Vec<_>>().join(" ");
        it.preview = if collapsed.chars().count() > 80 {
            let t: String = collapsed.chars().take(80).collect();
            format!("{t}…")
        } else {
            collapsed
        };
    }
    out
}

/// DET-PAP-061: one committed turn's changed regions, addressed by zero-based
/// document-order element index in the committed tree.
///
/// Indices rather than `data-pid` values: [`strip`] removes the ids before the
/// body reaches the canvas, but it removes only the attribute, so the element
/// sequence is identical either side of the strip. The frame resolves a target
/// by walking its own elements in document order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeSet {
    /// Smallest changed blocks in document order, descendants coalesced into a
    /// changed ancestor.
    pub targets: Vec<usize>,
    /// Nearest surviving context when no exact target survived. `None` selects
    /// the document-level fallback.
    pub fallback: Option<usize>,
}

impl ChangeSet {
    /// A turn that committed no observable change reveals nothing.
    pub fn is_empty(&self) -> bool {
        self.targets.is_empty() && self.fallback.is_none()
    }
}

/// One element's identity for change comparison: tag, attributes other than the
/// turn-local id, and its own direct text.
#[derive(Clone)]
struct SigItem {
    pid: String,
    depth: usize,
    sig: String,
}

/// Signature pass over an annotated tree. Text attaches to the innermost open
/// element via an explicit stack, so a deep edit marks the deep block rather
/// than smearing across its ancestors (unlike [`outline`]'s capped preview).
fn signatures(annotated: &str) -> Vec<SigItem> {
    let items: Rc<RefCell<Vec<SigItem>>> = Rc::new(RefCell::new(Vec::new()));
    let stack: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));
    let el_items = items.clone();
    let el_stack = stack.clone();
    let txt_items = items.clone();
    let txt_stack = stack.clone();
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let tag = el.tag_name().to_ascii_lowercase();
                let mut attrs: Vec<String> = el
                    .attributes()
                    .iter()
                    // Papyrus's own bookkeeping is not the author's edit:
                    // `data-pid` is re-minted every round, and DET-PAP-138's
                    // anchor appears the first time a document is written.
                    // Comparing either would report a whole document as
                    // changed the moment Papyrus touched it.
                    .filter(|a| a.name() != PID_ATTR && a.name() != ANCHOR_ATTR)
                    .map(|a| format!("{}={}", a.name(), a.value()))
                    .collect();
                // Attribute order is not meaningful; sort so a reordered start
                // tag is not reported as an edit.
                attrs.sort();
                let mut items = el_items.borrow_mut();
                let idx = items.len();
                items.push(SigItem {
                    pid: el.get_attribute(PID_ATTR).unwrap_or_default(),
                    depth: el_stack.borrow().len(),
                    sig: format!("<{tag} {}>", attrs.join(" ")),
                });
                drop(items);
                if !is_void(&tag) {
                    el_stack.borrow_mut().push(idx);
                    let end_stack = el_stack.clone();
                    let _ = el.on_end_tag(Box::new(move |_| {
                        end_stack.borrow_mut().pop();
                        Ok(())
                    }));
                }
                Ok(())
            }))
            .append_element_content_handler(text!("*", move |t| {
                let chunk = t.as_str();
                if !chunk.trim().is_empty() {
                    if let Some(&idx) = txt_stack.borrow().last() {
                        if let Some(item) = txt_items.borrow_mut().get_mut(idx) {
                            item.sig.push_str(chunk.trim());
                            item.sig.push(' ');
                        }
                    }
                }
                Ok(())
            })),
    );
    Rc::try_unwrap(items)
        .map(|c| c.into_inner())
        .unwrap_or_else(|rc| rc.borrow().clone())
}

/// DET-PAP-061: compare the annotated pre-turn and committed trees and report
/// the smallest changed surviving blocks in document order.
///
/// An element is changed when its turn-local id is new (the model inserted it)
/// or its signature differs from the same id before the turn. A changed
/// ancestor absorbs its descendants. When nothing exact survived — a deletion
/// or a wholesale replacement — the nearest surviving predecessor becomes the
/// fallback, else the document itself.
pub fn derive_change_targets(before_annotated: &str, after_annotated: &str) -> ChangeSet {
    let before = signatures(before_annotated);
    let after = signatures(after_annotated);
    let prior: HashMap<&str, &str> = before
        .iter()
        .map(|i| (i.pid.as_str(), i.sig.as_str()))
        .collect();

    let mut targets = Vec::new();
    // Depth of the shallowest marked ancestor whose subtree we are inside.
    let mut absorbing: Option<usize> = None;
    for (index, item) in after.iter().enumerate() {
        if let Some(d) = absorbing {
            if item.depth > d {
                continue;
            }
            absorbing = None;
        }
        let changed = match prior.get(item.pid.as_str()) {
            Some(sig) => *sig != item.sig,
            None => true,
        };
        if changed {
            targets.push(index);
            absorbing = Some(item.depth);
        }
    }

    if !targets.is_empty() {
        return ChangeSet {
            targets,
            fallback: None,
        };
    }

    // Nothing was added or altered. If ids disappeared, the turn deleted
    // content: reveal the surviving element that preceded the first deletion.
    let surviving: HashSet<&str> = after.iter().map(|i| i.pid.as_str()).collect();
    let first_deleted = before
        .iter()
        .position(|i| !surviving.contains(i.pid.as_str()));
    let Some(pos) = first_deleted else {
        // Identical trees: a turn that committed nothing reveals nothing.
        return ChangeSet::default();
    };
    let predecessor = before[..pos]
        .iter()
        .rev()
        .find_map(|i| after.iter().position(|a| a.pid == i.pid));
    ChangeSet {
        targets: Vec::new(),
        fallback: predecessor,
    }
}

fn is_void(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[path = "authoring/tools/reading.rs"]
mod reading;
pub use reading::read_element;

/// Remove every anchor from a fragment. Used where markup leaves Papyrus for
/// the model, and by tests that assert on markup shape; the stored document
/// and the shareable rendering keep theirs.
pub fn strip_anchors(fragment: &str) -> String {
    rewrite_str(
        fragment,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-papyrus-anchor]",
            |el: &mut Element| {
                el.remove_attribute(ANCHOR_ATTR);
                Ok(())
            }
        )),
    )
    .unwrap_or_else(|_| fragment.to_string())
}

/// DET-PAP-138: the durable anchor of the element addressed by `id`, read
/// before a replacement so it can be carried onto what replaces it.
fn anchor_of(annotated: &str, id: &str) -> Option<String> {
    let target_id = id.to_string();
    let found = RefCell::new(None);
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-pid]",
            |el: &mut Element| {
                if el.get_attribute(PID_ATTR).as_deref() == Some(target_id.as_str()) {
                    *found.borrow_mut() = el.get_attribute(ANCHOR_ATTR);
                }
                Ok(())
            }
        )),
    );
    found.into_inner().filter(|value| valid_anchor(value))
}

/// Look up an element's own tag by id (used by the contextual guard).
fn tag_of(annotated: &str, id: &str) -> Option<String> {
    let target_id = id.to_string();
    let found = RefCell::new(None);
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-pid]",
            |el: &mut Element| {
                if el.get_attribute(PID_ATTR).as_deref() == Some(target_id.as_str()) {
                    *found.borrow_mut() = Some(el.tag_name().to_ascii_lowercase());
                }
                Ok(())
            }
        )),
    );
    found.into_inner()
}

/// Human list of allowed tags, e.g. "a <td> or <th>".
fn allowed_label(tags: &[&str]) -> String {
    let parts: Vec<String> = tags.iter().map(|t| format!("<{t}>")).collect();
    match parts.len() {
        0 => "nothing".to_string(),
        1 => format!("a {}", parts[0]),
        _ => format!(
            "a {} or {}",
            parts[..parts.len() - 1].join(", "),
            parts[parts.len() - 1]
        ),
    }
}

/// Contextual structural guard (DET-PAP-018 step 5). `target_tag` is the tag of
/// the element the op addresses; `as_child` is true for AppendChild (target is
/// the intended parent), false for replace/insert (fragment takes the target's
/// place or a sibling slot). Rejects both a parent-only fragment placed outside
/// its parent AND the wrong kind of fragment placed where a specific child is
/// required (e.g. a `<p>` replacing a `<tr>`).
fn check_context(fragment: &str, target_tag: &str, as_child: bool) -> Result<(), ToolError> {
    let Some(frag) = fragment_top_tag(fragment) else {
        return Ok(()); // text-only / empty fragment — nothing to validate
    };
    let target = target_tag.to_ascii_lowercase();

    if as_child {
        // Appending into `target`: `target` is the parent.
        if let Some(allowed) = strict_children(&target) {
            // Strict container: the child must be one of the permitted tags.
            if allowed.contains(&frag.as_str()) {
                return Ok(());
            }
            return Err(ToolError::OrphanedFragment {
                got: frag,
                expected: format!(
                    "{} (a <{target}> can only contain those)",
                    allowed_label(allowed)
                ),
            });
        }
        // Ordinary container: reject only a parent-only fragment whose container
        // this isn't (e.g. appending a <tr> into a <div>).
        if let Some(po) = parent_only(&frag) {
            if !po.containers.contains(&target.as_str()) {
                return Err(ToolError::OrphanedFragment {
                    got: frag,
                    expected: format!("to be inside <{}>", po.context_label),
                });
            }
        }
        return Ok(());
    }

    // Replace / insert beside `target`: the fragment lands in `target`'s parent.
    if let Some(po_t) = parent_only(&target) {
        // `target` requires a specific parent → only a compatible sibling fits.
        match parent_only(&frag) {
            Some(po_f) if po_f.containers.iter().any(|c| po_t.containers.contains(c)) => Ok(()),
            _ => Err(ToolError::OrphanedFragment {
                got: frag,
                expected: format!("a <{}> here (inside <{}>)", po_t.tag, po_t.context_label),
            }),
        }
    } else {
        // Ordinary target → reject a parent-only fragment (it needs a container).
        if let Some(po) = parent_only(&frag) {
            return Err(ToolError::OrphanedFragment {
                got: frag,
                expected: format!("to be inside <{}>", po.context_label),
            });
        }
        Ok(())
    }
}

fn mutate<F>(annotated: &str, id: &str, f: F) -> Result<String, ToolError>
where
    F: Fn(&mut Element) + Send + Sync,
{
    mutate_raw(annotated, id, f).map(|out| reannotate(&out))
}

fn mutate_raw<F>(annotated: &str, id: &str, f: F) -> Result<String, ToolError>
where
    F: Fn(&mut Element) + Send + Sync,
{
    let target_id = id.to_string();
    let found = RefCell::new(false);
    let out = rewrite_str(
        annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-pid]",
            |el: &mut Element| {
                if el.get_attribute(PID_ATTR).as_deref() == Some(target_id.as_str()) {
                    *found.borrow_mut() = true;
                    f(el);
                }
                Ok(())
            }
        )),
    )
    .map_err(|e| ToolError::BadArguments(e.to_string()))?;
    if !*found.borrow() {
        return Err(ToolError::UnknownId(id.to_string()));
    }
    Ok(out)
}

fn is_executable_script_element(element: &Element<'_, '_>) -> bool {
    if !element.tag_name().eq_ignore_ascii_case("script")
        || element.has_attribute(STATE_ATTR)
        || element.get_attribute("src").is_some()
    {
        return false;
    }
    let Some(kind) = element.get_attribute("type") else {
        return true;
    };
    matches!(
        kind.split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "" | "module"
            | "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
            | "application/ecmascript"
    )
}

fn executable_script_content(annotated: &str, id: &str) -> Result<String, ToolError> {
    let target_id = id.to_string();
    let validity: Rc<RefCell<Option<Result<(), String>>>> = Rc::new(RefCell::new(None));
    let content = Rc::new(RefCell::new(String::new()));
    let collecting = Rc::new(std::cell::Cell::new(false));
    let element_validity = validity.clone();
    let text_content = content.clone();
    let element_collecting = collecting.clone();
    let text_collecting = collecting.clone();
    rewrite_str(
        annotated,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("[data-pid]", move |el: &mut Element| {
                if el.get_attribute(PID_ATTR).as_deref() != Some(target_id.as_str()) {
                    return Ok(());
                }
                element_collecting.set(true);
                let end_collecting = element_collecting.clone();
                let _ = el.on_end_tag(Box::new(move |_| {
                    end_collecting.set(false);
                    Ok(())
                }));
                let result = if el.has_attribute(STATE_ATTR) {
                    Err("the document-state script is protected".into())
                } else if !el.tag_name().eq_ignore_ascii_case("script") {
                    Err(format!(
                        "element is <{}>; edit_script requires an executable inline <script>",
                        el.tag_name()
                    ))
                } else if el.get_attribute("src").is_some() {
                    Err("edit_script requires an inline script without src".into())
                } else if !is_executable_script_element(el) {
                    Err("script type is not executable JavaScript".into())
                } else {
                    Ok(())
                };
                *element_validity.borrow_mut() = Some(result);
                Ok(())
            }))
            .append_element_content_handler(text!("[data-pid]", move |chunk| {
                if text_collecting.get() {
                    text_content.borrow_mut().push_str(chunk.as_str());
                }
                Ok(())
            })),
    )
    .map_err(|error| ToolError::BadArguments(error.to_string()))?;
    let validity = validity.borrow().clone();
    match validity.as_ref() {
        None => Err(ToolError::UnknownId(id.to_string())),
        Some(Err(message)) => Err(ToolError::BadArguments(message.clone())),
        Some(Ok(())) => Ok(content.borrow().clone()),
    }
}

fn edited_script_content(original: &str, edits: &[ScriptReplacement]) -> Result<String, ToolError> {
    if edits.is_empty() || edits.len() > MAX_SCRIPT_REPLACEMENTS {
        return Err(ToolError::BadArguments(format!(
            "edit_script requires 1 to {MAX_SCRIPT_REPLACEMENTS} replacements"
        )));
    }
    if edits
        .iter()
        .any(|edit| edit.new_code.to_ascii_lowercase().contains("</script"))
    {
        return Err(ToolError::BadArguments(
            "new_code must not contain a raw </script sequence".into(),
        ));
    }
    if edits.iter().all(|edit| edit.old_code == edit.new_code) {
        return Err(ToolError::BadArguments(
            "at least one replacement must change the script".into(),
        ));
    }

    let mut spans = Vec::with_capacity(edits.len());
    for (index, edit) in edits.iter().enumerate() {
        if edit.old_code.is_empty() {
            return Err(ToolError::BadArguments(format!(
                "replacement {} has empty old_code",
                index + 1
            )));
        }
        let mut matches = original
            .as_bytes()
            .windows(edit.old_code.len())
            .enumerate()
            .filter(|(_, candidate)| *candidate == edit.old_code.as_bytes())
            .map(|(start, _)| start);
        let Some(start) = matches.next() else {
            return Err(ToolError::BadArguments(format!(
                "replacement {} old_code was not found; read the script again",
                index + 1
            )));
        };
        if matches.next().is_some() {
            return Err(ToolError::BadArguments(format!(
                "replacement {} old_code is not unique; include more surrounding code",
                index + 1
            )));
        }
        spans.push((start, start + edit.old_code.len(), index));
    }
    spans.sort_by_key(|(start, _, _)| *start);
    if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err(ToolError::BadArguments(
            "replacement old_code spans overlap".into(),
        ));
    }

    let mut result = original.to_string();
    for &(start, end, index) in spans.iter().rev() {
        result.replace_range(start..end, &edits[index].new_code);
    }
    Ok(result)
}

fn edit_script(
    annotated: &str,
    id: &str,
    edits: &[ScriptReplacement],
) -> Result<String, ToolError> {
    let original = executable_script_content(annotated, id)?;
    let edited = edited_script_content(&original, edits)?;
    // No markup can be introduced: raw closing-script sequences were refused.
    // Avoid the general re-annotation/anchor pass so every byte outside the
    // selected script content remains exactly untouched.
    mutate_raw(annotated, id, move |element| {
        element.set_inner_content(&edited, ContentType::Html)
    })
}

/// `after`/`append` content attaches to the target's END tag; when that tag is
/// missing (an earlier unclosed fragment persisted — raw passthrough), lol_html
/// silently drops the content and returns the input unchanged. In that case the
/// element textually extends to EOF, so the fragment belongs there — and the
/// missing end tag is emitted too, otherwise a browser would foster-parent
/// non-table content ABOVE an unclosed table instead of rendering it at the
/// end (DET-PAP-018 4a). Never silently lose an edit the caller was told
/// succeeded. `eof_fragment` is what to append: content+closer for append
/// (content belongs inside), closer+content for insert-after (content belongs
/// beside).
fn mutate_or_append_at_eof<F>(
    annotated: &str,
    id: &str,
    eof_fragment: &str,
    f: F,
) -> Result<String, ToolError>
where
    F: Fn(&mut Element) + Send + Sync,
{
    let out = mutate_raw(annotated, id, f)?;
    if out == annotated && !eof_fragment.is_empty() {
        return Ok(reannotate(&format!("{annotated}{eof_fragment}")));
    }
    // New elements introduced by the edit get ids too; existing ids untouched.
    Ok(reannotate(&out))
}

/// DET-PAP-018: apply an edit by id. Returns the new annotated body. `strict`
/// enables the contextual structural guard; when false (the default, DD-012)
/// edits are applied without structural rejection — the stable-id tools and the
/// model are trusted, and model quality is the lever rather than more rules.
pub fn apply(annotated: &str, op: &EditOp, strict: bool) -> Result<String, ToolError> {
    let guard = |html: &str, target: &str, as_child: bool| -> Result<(), ToolError> {
        if strict {
            check_context(html, target, as_child)
        } else {
            Ok(())
        }
    };
    // DET-PAP-162: refuse before mutating. Only the ops that would rewrite or
    // remove the element are refused — `InsertBefore`/`InsertAfter` place a
    // sibling and touch nothing, so refusing them would cost the model a
    // legitimate position for no gain.
    match op {
        EditOp::ReplaceElement { id, .. }
        | EditOp::EditScript { id, .. }
        | EditOp::AppendChild { id, .. }
        | EditOp::DeleteElement { id }
            if is_state_id(annotated, id) =>
        {
            return Err(ToolError::ProtectedElement)
        }
        _ => {}
    }
    match op {
        // The author replaced the document, so every passage in it is new and
        // every comment on the old one honestly resolves to "passage removed".
        //
        // DET-PAP-162: the saved state is the one thing that does *not* go with
        // it. A regenerated body legitimately arrives carrying none, and the
        // reader's entered values are not the author's to discard by rewriting
        // a paragraph — so the existing element is carried across, exactly as
        // `ReplaceElement` carries an anchor (DET-PAP-138). A replacement that
        // brings its own state keeps it, which is what leaves an explicit
        // discard expressible.
        EditOp::ReplaceDocument { html } => {
            let replaced = reannotate(&strip(html));
            match (state_json(&replaced), state_json(annotated)) {
                (None, Some(carried)) => Ok(set_state_json(&replaced, &carried)),
                _ => Ok(replaced),
            }
        }
        EditOp::AppendDocument { html } => {
            // REQ-PAP-020 / DET-PAP-020: use the existing configured root guard.
            guard(html, "body", true)?;
            Ok(reannotate(&format!("{annotated}{}", strip(html))))
        }
        EditOp::DeleteElement { id } => mutate(annotated, id, |el| el.remove()),
        EditOp::SetReaderAccess { id, open, slices } => {
            use crate::reader_access::{set_part_access, PartAccessError, PartKey};
            match set_part_access(
                annotated,
                &PartKey::Pid(id.clone()),
                *open,
                slices.as_deref(),
            ) {
                Ok(Some(body)) => Ok(body),
                Ok(None) => Ok(annotated.to_string()),
                Err(PartAccessError::Unknown(_)) => Err(ToolError::UnknownId(id.clone())),
                Err(other) => Err(ToolError::BadArguments(other.to_string())),
            }
        }
        EditOp::EditScript { id, edits } => edit_script(annotated, id, edits),
        EditOp::ReplaceElement { id, html } => {
            let target = tag_of(annotated, id).ok_or_else(|| ToolError::UnknownId(id.clone()))?;
            guard(html, &target, false)?;
            // DET-PAP-138: the one point where a rewritten paragraph keeps the
            // identity a reader commented on. The replacement arrives from the
            // model or the author with no anchor of its own, so without this
            // the passage would look deleted the moment it was reworded.
            let html = carry_replacement_id(html, id);
            let html = match anchor_of(annotated, id) {
                Some(existing) => set_first_anchor(&html, &existing),
                None => html,
            };
            mutate(annotated, id, move |el| {
                el.replace(&html, ContentType::Html)
            })
        }
        EditOp::InsertBefore { id, html } => {
            let target = tag_of(annotated, id).ok_or_else(|| ToolError::UnknownId(id.clone()))?;
            guard(html, &target, false)?;
            let html = strip(html);
            mutate(annotated, id, move |el| el.before(&html, ContentType::Html))
        }
        EditOp::InsertAfter { id, html } => {
            let target = tag_of(annotated, id).ok_or_else(|| ToolError::UnknownId(id.clone()))?;
            guard(html, &target, false)?;
            let frag = strip(html);
            let eof = format!("</{target}>{frag}"); // close the dangling target, then the sibling
            mutate_or_append_at_eof(annotated, id, &eof, move |el| {
                el.after(&frag, ContentType::Html)
            })
        }
        EditOp::AppendChild { id, html } => {
            let target = tag_of(annotated, id).ok_or_else(|| ToolError::UnknownId(id.clone()))?;
            guard(html, &target, true)?;
            let frag = strip(html);
            let eof = format!("{frag}</{target}>"); // child inside, then close the dangling target
            mutate_or_append_at_eof(annotated, id, &eof, move |el| {
                el.append(&frag, ContentType::Html)
            })
        }
    }
}

#[cfg(test)]
#[path = "authoring/tools/editing_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "authoring/tools/reveal_tests.rs"]
mod reveal_tests;

#[cfg(test)]
mod reading_tests {
    use super::*;

    fn render(_: usize, item: &OutlineItem) -> String {
        format!(
            "{}{} <{}> {}",
            "  ".repeat(item.depth),
            item.id,
            item.tag,
            item.preview
        )
    }

    fn long_document(paragraphs: usize) -> String {
        let mut html = String::from("<h1>Quarterly operations record</h1>");
        for index in 0..paragraphs {
            if index == 900 {
                html.push_str("<h2>Second part</h2>");
            }
            if index == 1800 {
                html.push_str("<h2>Third part</h2>");
            }
            html.push_str(&format!(
                "<p>Paragraph {index} about budget, growth and the quarterly plan for the team.</p>"
            ));
        }
        annotate(&html)
    }

    /// UT-PAP-1031 (REQ-PAP-414, DET-PAP-418, issue #1687).
    #[test]
    fn ut_pap_1031_long_outline_starts_with_overview() {
        // A listing within the overview budget is returned whole, as before.
        let short = annotate("<h1>T</h1><p>One</p><p>Two</p>");
        let items = outline(&short);
        let whole = items
            .iter()
            .enumerate()
            .map(|(i, it)| render(i, it))
            .collect::<Vec<_>>();
        assert_eq!(
            outline_page(&items, None, render).unwrap(),
            whole.join("\n")
        );

        let annotated = long_document(2700);
        let items = outline(&annotated);
        assert_eq!(items.len(), 2703);
        let first = outline_page(&items, None, render).unwrap();
        assert!(first.len() <= OVERVIEW_BUDGET, "{} bytes", first.len());
        assert!(first.starts_with("Overview of a long document: 2703 elements, 3 headings."));
        let h1 = format!("{} — 2702 elements", render(0, &items[0]));
        let second = items
            .iter()
            .position(|it| it.preview.starts_with("Second part"))
            .unwrap();
        let third = items
            .iter()
            .position(|it| it.preview.starts_with("Third part"))
            .unwrap();
        let h2a = format!("{} — 900 elements", render(second, &items[second]));
        let h2b = format!("{} — 900 elements", render(third, &items[third]));
        let (a, b, c) = (
            first.find(&h1).unwrap(),
            first.find(&h2a).unwrap(),
            first.find(&h2b).unwrap(),
        );
        assert!(
            a < b && b < c,
            "headings in order with true section sizes:\n{first}"
        );
        let opening = first.split("\nOpening:\n").nth(1).unwrap();
        let lines: Vec<&str> = opening.lines().collect();
        let closing = lines.last().unwrap();
        assert!(closing.starts_with("Use find_in_document to find text, read_element"));
        let shown = &lines[..lines.len() - 1];
        assert!(!shown.is_empty());
        for (index, line) in shown.iter().enumerate() {
            assert_eq!(*line, render(index, &items[index]), "opening in order");
        }
        let last_id = &items[shown.len() - 1].id;
        assert!(closing.contains(&format!("after=\"{last_id}\"")));
        // Continuing after the named id lists the next element first and
        // keeps the read budget.
        let next = outline_page(&items, Some(last_id), render).unwrap();
        assert!(next.starts_with(&render(shown.len(), &items[shown.len()])));
        assert!(next.len() > OVERVIEW_BUDGET && next.len() <= READ_BUDGET + 200);

        // Many headings stop within half the budget and say how many remain.
        let many: String = (0..500)
            .map(|i| format!("<h2>Section {i}</h2><p>Text {i}</p>"))
            .collect();
        let annotated = annotate(&many);
        let items = outline(&annotated);
        let first = outline_page(&items, None, render).unwrap();
        assert!(first.len() <= OVERVIEW_BUDGET);
        let headings_part = first.split("\nOpening:").next().unwrap();
        assert!(headings_part.len() <= OVERVIEW_BUDGET / 2);
        assert!(headings_part.contains(" more headings."));
        assert!(first.split("\nOpening:\n").nth(1).unwrap().lines().count() >= 2);
    }

    /// UT-PAP-1032 (REQ-PAP-414, DET-PAP-418, issue #1687).
    #[test]
    fn ut_pap_1032_find_in_document_matches() {
        let mut html = String::from("<h1>Record</h1>");
        for index in 0..40 {
            html.push_str(&format!("<p>Entry {index} lists a budget figure.</p>"));
        }
        html.push_str(
            "<section><p>Closing notes.</p><p>The audit found 17 missing invoices &amp; one receipt.</p></section>",
        );
        html.push_str("<p>Grüße an ÄRGER und Öl.</p><script>var missing = 'invoices';</script>");
        let annotated = annotate(&html);
        let items = outline(&annotated);
        let planted = items
            .iter()
            .find(|it| it.preview.starts_with("The audit found"))
            .unwrap();

        let found = find_in_document(&annotated, "  MISSING \n invoices ", None).unwrap();
        let lines: Vec<&str> = found.lines().collect();
        assert_eq!(lines[0], "1 elements match \"MISSING invoices\".");
        assert!(lines[1].starts_with(&format!(
            "{} <p> The audit found 17 missing invoices & one receipt.",
            planted.id
        )));
        assert_eq!(
            lines.len(),
            2,
            "the section and the script are not listed:\n{found}"
        );

        let words = find_in_document(&annotated, "invoices audit", None).unwrap();
        assert!(words.starts_with("No element contains the whole phrase; these contain all of its words.\n1 elements match"));
        assert!(words.contains(&planted.id));

        assert_eq!(
            find_in_document(&annotated, "nothing like this", None).unwrap(),
            "No element contains \"nothing like this\" or all of its words."
        );

        let many = find_in_document(&annotated, "budget figure", Some(5)).unwrap();
        let lines: Vec<&str> = many.lines().collect();
        assert_eq!(lines[0], "40 elements match \"budget figure\".");
        assert_eq!(lines.len(), 7);
        assert!(lines[1].contains("Entry 0 ") && lines[5].contains("Entry 4 "));
        assert_eq!(lines[6], "… 35 more. Use a more specific query.");
        assert_eq!(
            find_in_document(&annotated, "budget figure", Some(0))
                .unwrap()
                .lines()
                .count(),
            3
        );
        assert_eq!(
            find_in_document(&annotated, "budget figure", Some(99))
                .unwrap()
                .lines()
                .count(),
            22
        );

        assert!(find_in_document(&annotated, "   ", None).is_err());
        assert!(find_in_document(&annotated, &"a".repeat(257), None).is_err());
        assert!(find_in_document(&annotated, &"a".repeat(256), None).is_ok());

        let umlaut = find_in_document(&annotated, "ärger UND öl", None).unwrap();
        assert!(umlaut.starts_with("1 elements match"), "{umlaut}");

        // Snippets stay within 160 characters, around the match, on character boundaries.
        let long = format!(
            "<p>{}Zielwert erreicht.{}</p>",
            "ä".repeat(300),
            "ö".repeat(300)
        );
        let annotated_long = annotate(&long);
        let result = find_in_document(&annotated_long, "zielwert", None).unwrap();
        let snippet = result
            .lines()
            .nth(1)
            .unwrap()
            .splitn(3, ' ')
            .nth(2)
            .unwrap();
        assert!(
            snippet.chars().count() <= 160,
            "{}",
            snippet.chars().count()
        );
        assert!(snippet.contains("Zielwert erreicht."));
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));

        // Read-only: the annotated document is untouched.
        let before = annotated.clone();
        let _ = find_in_document(&annotated, "audit", None);
        assert_eq!(annotated, before);
    }

    #[test]
    fn ut_pap_1062_find_in_document_searches_code_and_attributes() {
        // CONFORMANCE: REQ-PAP-414 / UT-PAP-1062
        // COUNTEREXAMPLE: a constant in a script or an attribute value is
        // unfindable, an ancestor is listed for its child's code, Papyrus's
        // own ids match, or a code hit is indistinguishable from visible text.
        let html = "<p>Rows and columns</p>\
            <div class=\"board\"><canvas id=\"game-canvas\" width=\"300\"></canvas></div>\
            <script>const   COLS = 10;\nconst ROWS = 20;</script>\
            <style>.board { max-width: 240px; }</style>";
        let annotated = annotate(html);
        let items = outline(&annotated);
        let id_of = |tag: &str| items.iter().find(|it| it.tag == tag).unwrap().id.clone();
        let (script, canvas, style, para) =
            (id_of("script"), id_of("canvas"), id_of("style"), id_of("p"));

        let found = find_in_document(&annotated, "cols  = 10", None).unwrap();
        let lines: Vec<&str> = found.lines().collect();
        assert_eq!(lines[0], "1 elements match \"cols = 10\".", "{found}");
        assert!(
            lines[1].starts_with(&format!("{script} <script> code: "))
                && lines[1].contains("const COLS = 10;"),
            "{found}"
        );

        let found = find_in_document(&annotated, "game-canvas", None).unwrap();
        let lines: Vec<&str> = found.lines().collect();
        assert_eq!(lines.len(), 2, "only the canvas, not its div: {found}");
        assert!(
            lines[1].starts_with(&format!("{canvas} <canvas> code: "))
                && lines[1].contains("id=\"game-canvas\""),
            "{found}"
        );

        let found = find_in_document(&annotated, "max-width", None).unwrap();
        assert!(
            found.contains(&format!("{style} <style> code: ")),
            "{found}"
        );

        let found = find_in_document(&annotated, "columns", None).unwrap();
        assert_eq!(
            found,
            format!("1 elements match \"columns\".\n{para} <p> Rows and columns")
        );

        // Papyrus's own addressing never matches.
        assert_eq!(
            find_in_document(&annotated, &format!("data-pid=\"{script}\""), None).unwrap(),
            format!("No element contains \"data-pid=\"{script}\"\" or all of its words.")
        );

        let words = find_in_document(&annotated, "cols 10", None).unwrap();
        assert!(
            words.starts_with("No element contains the whole phrase; these contain all of its words.\n1 elements match")
                && words.contains(&format!("{script} <script> code: ")),
            "{words}"
        );

        // Code never joins an ancestor's visible text.
        let texts = element_texts(&annotated);
        assert!(texts.iter().all(|entry| !entry.text.contains("COLS")));

        let specs = crate::authoring::tool_specs();
        let find = specs
            .iter()
            .find(|spec| spec.name == "find_in_document")
            .unwrap();
        assert!(find
            .description
            .contains("script and style code and attribute values"));
        let prompt = crate::authoring::prompt::tool_system_prompt();
        assert!(prompt.contains(
            "only for plain-text sources and referenced Papyrus documents attached to this chat; to find something in the document being edited, including its script code and attribute values, use find_in_document."
        ));
    }
}
