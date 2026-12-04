//! REQ-PAP-383 / DET-PAP-381 (issues #1484, #1515): which parts of a document
//! its author opened for recipients, and the one rewrite that opens or locks a
//! part.
//!
//! An author opens a part by marking its element with `data-papyrus-open`, and
//! locks one with `data-papyrus-locked`; the nearest mark around an element
//! decides its access. A mark may also name top-level keys of the document's
//! state (slices) that the part's fields write. The marks live in the
//! document's bytes, so in a received document they are part of what the
//! author signed (DD-184): a recipient cannot widen them without breaking the
//! signature, and the server reads them from the body it stores, never from
//! anything the page sends.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::{Rc, Weak};

use html5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{parse_document, Attribute, QualName};
use lol_html::html_content::Element;
use lol_html::{element, rewrite_str, RewriteStrSettings};

/// The exact attribute an author's open mark uses. Prefixed or suffixed names
/// (`data-papyrus-opened`, `x-data-papyrus-open`) are different attributes.
pub const OPEN_ATTR: &str = "data-papyrus-open";
/// The exact attribute an author's lock mark uses (issue #1515).
pub const LOCKED_ATTR: &str = "data-papyrus-locked";

/// A slice name longer than this is ignored rather than admitted.
pub const MAX_SLICE_BYTES: usize = 128;

/// Elements whose own text a recipient may write when open (REQ-PAP-383).
pub const TEXT_BLOCK_TAGS: &[&str] = &[
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "li",
    "td",
    "th",
    "dt",
    "dd",
    "caption",
    "figcaption",
    "blockquote",
    "pre",
    "div",
    "section",
    "article",
    "aside",
    "header",
    "footer",
    "address",
    "label",
    "summary",
];
/// Content that keeps an element from being a text block: a recipient's plain
/// text would erase it.
const NOT_TEXT: &[&str] = &[
    "input", "select", "textarea", "button", "img", "picture", "video", "audio", "canvas", "svg",
    "iframe", "object", "embed", "script", "style", "template",
];

/// The open slices of one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenSlices {
    /// No mark names a slice: every top-level state key is open, so
    /// interactive documents keep working, also when the author opened only
    /// text.
    Default,
    /// At least one mark names a slice: only the named slices are open.
    Declared(BTreeSet<String>),
}

impl OpenSlices {
    /// Whether a recipient may write state whose path starts with `first`.
    pub fn admits(&self, first: &str) -> bool {
        match self {
            OpenSlices::Default => !first.is_empty(),
            OpenSlices::Declared(set) => set.contains(first),
        }
    }
}

/// Split one attribute value into its admissible slice names.
pub fn slice_tokens(value: &str) -> impl Iterator<Item = &str> {
    value
        .split_ascii_whitespace()
        .filter(|token| !token.is_empty() && token.len() <= MAX_SLICE_BYTES)
}

/// The open slices declared by `body`.
pub fn open_slices(body: &str) -> OpenSlices {
    let slices = RefCell::new(BTreeSet::new());
    let selector = format!("[{OPEN_ATTR}]");
    let parsed = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            selector.as_str(),
            |el: &mut Element| {
                if let Some(value) = el.get_attribute(OPEN_ATTR) {
                    let mut slices = slices.borrow_mut();
                    for token in slice_tokens(&value) {
                        slices.insert(token.to_string());
                    }
                }
                Ok(())
            }
        )),
    );
    // A body the parser cannot read declares nothing open: refusing every
    // recipient write is the safe reading of a document we cannot inspect.
    if parsed.is_err() {
        return OpenSlices::Declared(BTreeSet::new());
    }
    let slices = slices.into_inner();
    if slices.is_empty() {
        OpenSlices::Default
    } else {
        OpenSlices::Declared(slices)
    }
}

// ---------------------------------------------------------------------------
// A small HTML5 tree, built by html5ever exactly as a browser builds it, so
// omitted end tags in imported HTML resolve the same parts the page sees.

struct Node {
    parent: RefCell<Weak<Node>>,
    children: RefCell<Vec<Rc<Node>>>,
    name: Option<QualName>,
    attrs: RefCell<Vec<Attribute>>,
    template: Option<Rc<Node>>,
    text: RefCell<Option<String>>,
}

impl Node {
    fn new(name: Option<QualName>, attrs: Vec<Attribute>, template: bool) -> Rc<Node> {
        Rc::new(Node {
            parent: RefCell::new(Weak::new()),
            children: RefCell::new(Vec::new()),
            name,
            attrs: RefCell::new(attrs),
            template: template.then(|| Node::new(None, Vec::new(), false)),
            text: RefCell::new(None),
        })
    }
    fn new_text(text: String) -> Rc<Node> {
        Rc::new(Node {
            parent: RefCell::new(Weak::new()),
            children: RefCell::new(Vec::new()),
            name: None,
            attrs: RefCell::new(Vec::new()),
            template: None,
            text: RefCell::new(Some(text)),
        })
    }
    fn tag(&self) -> &str {
        self.name.as_ref().map(|n| n.local.as_ref()).unwrap_or("")
    }
    fn attr(&self, name: &str) -> Option<String> {
        self.attrs
            .borrow()
            .iter()
            .find(|a| a.name.ns.is_empty() && &*a.name.local == name)
            .map(|a| a.value.to_string())
    }
    fn has(&self, name: &str) -> bool {
        self.attr(name).is_some()
    }
    fn set(&self, name: &str, value: &str) {
        let mut attrs = self.attrs.borrow_mut();
        if let Some(a) = attrs
            .iter_mut()
            .find(|a| a.name.ns.is_empty() && &*a.name.local == name)
        {
            a.value = StrTendril::from_slice(value);
        } else {
            attrs.push(Attribute {
                name: QualName::new(None, html5ever::ns!(), html5ever::LocalName::from(name)),
                value: StrTendril::from_slice(value),
            });
        }
    }
    fn remove(&self, name: &str) {
        self.attrs
            .borrow_mut()
            .retain(|a| !(a.name.ns.is_empty() && &*a.name.local == name));
    }
    fn parent(&self) -> Option<Rc<Node>> {
        self.parent.borrow().upgrade()
    }
    fn detach(self: &Rc<Self>) {
        if let Some(parent) = self.parent() {
            parent
                .children
                .borrow_mut()
                .retain(|c| !Rc::ptr_eq(c, self));
        }
        *self.parent.borrow_mut() = Weak::new();
    }
}

struct Sink {
    document: Rc<Node>,
}

impl Sink {
    fn append_to(parent: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        match child {
            NodeOrText::AppendNode(node) => {
                node.detach();
                *node.parent.borrow_mut() = Rc::downgrade(parent);
                parent.children.borrow_mut().push(node);
            }
            NodeOrText::AppendText(tendril) => {
                let mut children = parent.children.borrow_mut();
                if let Some(last) = children.last() {
                    let mut existing = last.text.borrow_mut();
                    if let Some(buf) = existing.as_mut() {
                        buf.push_str(&tendril);
                        return;
                    }
                }
                let text_node = Node::new_text(tendril.to_string());
                *text_node.parent.borrow_mut() = Rc::downgrade(parent);
                children.push(text_node);
            }
        }
    }
}

impl TreeSink for Sink {
    type Handle = Rc<Node>;
    type Output = Rc<Node>;
    type ElemName<'a>
        = &'a QualName
    where
        Self: 'a;

    fn finish(self) -> Rc<Node> {
        self.document
    }
    fn parse_error(&self, _: Cow<'static, str>) {}
    fn get_document(&self) -> Rc<Node> {
        self.document.clone()
    }
    fn elem_name<'a>(&'a self, target: &'a Rc<Node>) -> &'a QualName {
        target.name.as_ref().expect("an element")
    }
    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Rc<Node> {
        Node::new(Some(name), attrs, flags.template)
    }
    fn create_comment(&self, _: StrTendril) -> Rc<Node> {
        Node::new(None, Vec::new(), false)
    }
    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Rc<Node> {
        Node::new(None, Vec::new(), false)
    }
    fn append(&self, parent: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        Sink::append_to(parent, child)
    }
    fn append_based_on_parent_node(
        &self,
        element: &Rc<Node>,
        prev: &Rc<Node>,
        child: NodeOrText<Rc<Node>>,
    ) {
        if element.parent().is_some() {
            self.append_before_sibling(element, child)
        } else {
            self.append(prev, child)
        }
    }
    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn get_template_contents(&self, target: &Rc<Node>) -> Rc<Node> {
        target.template.clone().expect("a template")
    }
    fn same_node(&self, x: &Rc<Node>, y: &Rc<Node>) -> bool {
        Rc::ptr_eq(x, y)
    }
    fn set_quirks_mode(&self, _: QuirksMode) {}
    fn append_before_sibling(&self, sibling: &Rc<Node>, child: NodeOrText<Rc<Node>>) {
        let Some(parent) = sibling.parent() else {
            return;
        };
        match child {
            NodeOrText::AppendNode(node) => {
                node.detach();
                *node.parent.borrow_mut() = Rc::downgrade(&parent);
                let mut children = parent.children.borrow_mut();
                let at = children
                    .iter()
                    .position(|c| Rc::ptr_eq(c, sibling))
                    .unwrap_or(children.len());
                children.insert(at, node);
            }
            NodeOrText::AppendText(tendril) => {
                let mut children = parent.children.borrow_mut();
                let at = children
                    .iter()
                    .position(|c| Rc::ptr_eq(c, sibling))
                    .unwrap_or(children.len());
                if at > 0 {
                    let mut existing = children[at - 1].text.borrow_mut();
                    if let Some(buf) = existing.as_mut() {
                        buf.push_str(&tendril);
                        return;
                    }
                }
                let text_node = Node::new_text(tendril.to_string());
                *text_node.parent.borrow_mut() = Rc::downgrade(&parent);
                children.insert(at, text_node);
            }
        }
    }
    fn add_attrs_if_missing(&self, target: &Rc<Node>, attrs: Vec<Attribute>) {
        let mut existing = target.attrs.borrow_mut();
        let names: HashSet<QualName> = existing.iter().map(|a| a.name.clone()).collect();
        existing.extend(attrs.into_iter().filter(|a| !names.contains(&a.name)));
    }
    fn remove_from_parent(&self, target: &Rc<Node>) {
        target.detach()
    }
    fn reparent_children(&self, node: &Rc<Node>, new_parent: &Rc<Node>) {
        let children: Vec<Rc<Node>> = node.children.borrow_mut().drain(..).collect();
        for child in children {
            *child.parent.borrow_mut() = Rc::downgrade(new_parent);
            new_parent.children.borrow_mut().push(child);
        }
    }
}

fn parse(body: &str) -> Rc<Node> {
    let sink = Sink {
        document: Node::new(None, Vec::new(), false),
    };
    parse_document(sink, Default::default()).one(body)
}

fn elements(root: &Rc<Node>, out: &mut Vec<Rc<Node>>) {
    for child in root.children.borrow().iter() {
        if child.name.is_some() {
            out.push(child.clone());
            elements(child, out);
        }
    }
}

fn all_elements(root: &Rc<Node>) -> Vec<Rc<Node>> {
    let mut out = Vec::new();
    elements(root, &mut out);
    out
}

/// What a recipient may do with one element (REQ-PAP-383).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Open,
    Locked,
    Fixed,
}

fn is_control(node: &Node) -> bool {
    match node.tag() {
        "input" => {
            !node.has("disabled")
                && !node
                    .attr("type")
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden"))
        }
        "select" | "textarea" => !node.has("disabled"),
        _ => false,
    }
}

/// Whether some mark of the tree names a slice: then unmarked fields are
/// fixed (issue #1484's rule, kept by #1515).
fn declares_slices(root: &Rc<Node>) -> bool {
    all_elements(root).iter().any(|n| {
        n.attr(OPEN_ATTR)
            .is_some_and(|v| slice_tokens(&v).next().is_some())
    })
}

fn access(node: &Rc<Node>, declared: bool) -> Access {
    let mut current = Some(node.clone());
    while let Some(element) = current {
        if element.name.is_some() {
            if element.has(LOCKED_ATTR) {
                return Access::Locked;
            }
            if element.has(OPEN_ATTR) {
                return Access::Open;
            }
        }
        current = element.parent();
    }
    if is_control(node) && !declared {
        Access::Open
    } else {
        Access::Fixed
    }
}

fn holds_any(node: &Rc<Node>, tags: &[&[&str]]) -> bool {
    node.children.borrow().iter().any(|child| {
        child.name.is_some()
            && (tags.iter().any(|set| set.contains(&child.tag())) || holds_any(child, tags))
    })
}

/// Whether `node` has the shape of a text block, its access aside.
fn text_block_shape(node: &Rc<Node>) -> bool {
    TEXT_BLOCK_TAGS.contains(&node.tag()) && !holds_any(node, &[TEXT_BLOCK_TAGS, NOT_TEXT])
}

fn anchor(node: &Node) -> Option<String> {
    node.attr(crate::tools::ANCHOR_ATTR)
        .filter(|a| crate::tools::valid_anchor(a))
}

/// The anchors of every open text block of `body` (REQ-PAP-383).
pub fn open_text_blocks(body: &str) -> BTreeSet<String> {
    let root = parse(body);
    let declared = declares_slices(&root);
    all_elements(&root)
        .iter()
        .filter(|node| text_block_shape(node) && access(node, declared) == Access::Open)
        .filter_map(|node| anchor(node))
        .collect()
}

/// Which element a rewrite addresses.
#[derive(Debug, Clone)]
pub enum PartKey {
    /// A durable anchor (`data-papyrus-anchor`): the direct route.
    Anchor(String),
    /// A transient outline id (`data-pid`): the conversation tool.
    Pid(String),
}

impl PartKey {
    fn attr(&self) -> &'static str {
        match self {
            PartKey::Anchor(_) => crate::tools::ANCHOR_ATTR,
            PartKey::Pid(_) => crate::tools::PID_ATTR,
        }
    }
    fn value(&self) -> &str {
        match self {
            PartKey::Anchor(v) | PartKey::Pid(v) => v,
        }
    }
}

/// Why a rewrite could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartAccessError {
    /// No element, or more than one, carries the key.
    Unknown(String),
    /// An element the rewrite must change has no identity to change it by.
    Unaddressable,
}

impl std::fmt::Display for PartAccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PartAccessError::Unknown(key) => write!(f, "no part of this document is '{key}'"),
            PartAccessError::Unaddressable => {
                write!(f, "this part cannot be changed until the document is saved")
            }
        }
    }
}

#[derive(Default, Clone)]
struct Change {
    open: Option<Option<String>>,
    locked: Option<Option<String>>,
}

/// DET-PAP-381: open or lock one part. `Ok(None)` means nothing would change.
/// Only `data-papyrus-open` and `data-papyrus-locked` are written; every other
/// byte of `body` is kept.
pub fn set_part_access(
    body: &str,
    key: &PartKey,
    open: bool,
    slices: Option<&[String]>,
) -> Result<Option<String>, PartAccessError> {
    let root = parse(body);
    let nodes = all_elements(&root);
    let matches: Vec<&Rc<Node>> = nodes
        .iter()
        .filter(|n| n.attr(key.attr()).as_deref() == Some(key.value()))
        .collect();
    let [target] = matches.as_slice() else {
        return Err(PartAccessError::Unknown(key.value().to_string()));
    };
    let target = (*target).clone();
    let mut inside = Vec::new();
    elements(&target, &mut inside);

    // Record every mark before, apply the rule on the tree, then diff.
    let snapshot = |n: &Rc<Node>| (n.attr(OPEN_ATTR), n.attr(LOCKED_ATTR));
    let mut touched: Vec<Rc<Node>> = vec![target.clone()];
    touched.extend(inside.iter().cloned());
    let before: Vec<_> = touched.iter().map(snapshot).collect();

    if open {
        for node in &touched {
            node.remove(LOCKED_ATTR);
        }
        match slices {
            Some(slices) if !slices.is_empty() => target.set(OPEN_ATTR, &slices.join(" ")),
            _ => {
                if access(&target, declares_slices(&root)) != Access::Open {
                    let value = target.attr(OPEN_ATTR).unwrap_or_default();
                    target.set(OPEN_ATTR, &value);
                }
            }
        }
    } else {
        target.remove(OPEN_ATTR);
        for node in &inside {
            node.remove(OPEN_ATTR);
            node.remove(LOCKED_ATTR);
        }
        let declared = declares_slices(&root);
        let needs_lock = access(&target, declared) != Access::Locked
            || inside.iter().any(|n| access(n, declared) != Access::Locked);
        if needs_lock {
            target.set(LOCKED_ATTR, "");
        }
    }

    let mut changes: BTreeMap<(&'static str, String), Change> = BTreeMap::new();
    for (node, (open_before, locked_before)) in touched.iter().zip(before) {
        let (open_after, locked_after) = snapshot(node);
        if open_after == open_before && locked_after == locked_before {
            continue;
        }
        // The node's identity in the source: its outline id when the body is
        // annotated, otherwise its durable anchor.
        let id = match key {
            PartKey::Pid(_) => node
                .attr(crate::tools::PID_ATTR)
                .map(|v| (crate::tools::PID_ATTR, v)),
            PartKey::Anchor(_) => None,
        }
        .or_else(|| anchor(node).map(|v| (crate::tools::ANCHOR_ATTR, v)))
        .ok_or(PartAccessError::Unaddressable)?;
        let change = changes.entry(id).or_default();
        if open_after != open_before {
            change.open = Some(open_after);
        }
        if locked_after != locked_before {
            change.locked = Some(locked_after);
        }
    }
    if changes.is_empty() {
        return Ok(None);
    }
    let applied = Cell::new(0usize);
    let output = rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*",
            |el: &mut Element| {
                for attr in [crate::tools::PID_ATTR, crate::tools::ANCHOR_ATTR] {
                    let Some(value) = el.get_attribute(attr) else {
                        continue;
                    };
                    if let Some(change) = changes.get(&(attr, value)) {
                        for (name, wanted) in
                            [(OPEN_ATTR, &change.open), (LOCKED_ATTR, &change.locked)]
                        {
                            match wanted {
                                Some(Some(v)) => el.set_attribute(name, v)?,
                                Some(None) => el.remove_attribute(name),
                                None => {}
                            }
                        }
                        applied.set(applied.get() + 1);
                        break;
                    }
                }
                Ok(())
            }
        )),
    )
    .map_err(|_| PartAccessError::Unaddressable)?;
    if applied.get() != changes.len() {
        return Err(PartAccessError::Unaddressable);
    }
    Ok(Some(output))
}

/// REQ-PAP-077 / REQ-PAP-383 / DET-PAP-381 (issues #951, #1960): reason
/// returned whenever a clone write attempts to alter, delete, replace, or
/// unlock a part locked by the original author.
pub const CLONE_LOCKED_REASON: &str = "This change touches a part locked by the original author. Locked parts cannot be edited, deleted, replaced, or unlocked in a copy — you can still edit the rest of the document.";

/// One author-locked subtree inherited by a clone and its descendants.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct InheritedLock {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub tag: String,
    pub digest: String,
}

fn is_transient_attr(name: &str) -> bool {
    name == crate::tools::PID_ATTR
        || name == crate::tools::ANCHOR_ATTR
        || name == "data-papyrus-reader-open"
        || name == "data-papyrus-reader-dim"
        || name == "data-papyrus-reader-selected"
        || name == "data-papyrus-recipient-text"
        || name == "data-papyrus-recipient-locked"
        || name == "data-papyrus-placeholder"
        || name == "data-papyrus-empty"
        || name.starts_with("data-papyrus-inline-")
}

fn push_len_str(out: &mut String, s: &str) {
    out.push_str(&s.len().to_string());
    out.push(':');
    out.push_str(s);
}

fn serialize_canonical_subtree(node: &Rc<Node>, is_root: bool, out: &mut String) {
    if let Some(text) = node.text.borrow().as_ref() {
        out.push('T');
        push_len_str(out, text);
        return;
    }
    if node.name.is_none() {
        return;
    }
    if !is_root && node.has(OPEN_ATTR) && !node.has(LOCKED_ATTR) {
        out.push('O');
        push_len_str(out, node.tag());
        let open_val = node.attr(OPEN_ATTR).unwrap_or_default();
        let mut tokens: Vec<&str> = slice_tokens(&open_val).collect();
        tokens.sort_unstable();
        push_len_str(out, &tokens.join(" "));
        return;
    }
    out.push('E');
    push_len_str(out, node.tag());
    let mut attrs: Vec<(String, String)> = node
        .attrs
        .borrow()
        .iter()
        .filter(|a| a.name.ns.is_empty() && !is_transient_attr(&a.name.local))
        .map(|a| (a.name.local.to_string(), a.value.to_string()))
        .collect();
    attrs.sort();
    out.push('[');
    for (name, value) in attrs {
        push_len_str(out, &name);
        out.push('=');
        push_len_str(out, &value);
    }
    out.push(']');
    for child in node.children.borrow().iter() {
        serialize_canonical_subtree(child, false, out);
    }
    out.push(';');
}

/// Deterministic content digest of an author-locked HTML5 subtree.
fn canonical_lock_digest(node: &Rc<Node>) -> String {
    let mut buf = String::new();
    serialize_canonical_subtree(node, true, &mut buf);
    crate::ledger::content_hash(buf.as_bytes())
}

fn nearest_strict_mark_is_locked(node: &Rc<Node>) -> bool {
    let mut current = node.parent();
    while let Some(el) = current {
        if el.name.is_some() {
            if el.has(LOCKED_ATTR) {
                return true;
            }
            if el.has(OPEN_ATTR) {
                return false;
            }
        }
        current = el.parent();
    }
    false
}

/// Collect the inherited locks for a newly cloned document from its anchored
/// authored body and any locks already carried by its parent.
pub fn extract_inherited_locks(body: &str, parent_locks: &[InheritedLock]) -> Vec<InheritedLock> {
    let root = parse(body);
    let mut result = parent_locks.to_vec();
    let mut remaining_parent = parent_locks.to_vec();
    for node in all_elements(&root) {
        if !node.has(LOCKED_ATTR) || nearest_strict_mark_is_locked(&node) {
            continue;
        }
        let found = InheritedLock {
            anchor: anchor(&node),
            tag: node.tag().to_string(),
            digest: canonical_lock_digest(&node),
        };
        if let Some(pos) = remaining_parent.iter().position(|parent| {
            parent.tag == found.tag
                && parent.digest == found.digest
                && match (&parent.anchor, &found.anchor) {
                    (Some(pa), Some(fa)) => pa == fa,
                    (None, None) => true,
                    _ => false,
                }
        }) {
            remaining_parent.remove(pos);
        } else {
            result.push(found);
        }
    }
    result
}

/// Verify that every inherited lock in `locks` survives intact in `body`.
/// Returns updated `InheritedLock` entries (preserving refreshed anchors when
/// an anchored lock was replaced verbatim without preserving its prior anchor).
pub fn verify_inherited_locks(
    body: &str,
    locks: &[InheritedLock],
) -> Result<Vec<InheritedLock>, String> {
    if locks.is_empty() {
        return Ok(Vec::new());
    }
    let root = parse(body);
    let nodes = all_elements(&root);
    let all_anchors: HashSet<String> = nodes.iter().filter_map(|n| anchor(n)).collect();
    let candidates: Vec<(Option<String>, String, String)> = nodes
        .iter()
        .filter(|n| n.has(LOCKED_ATTR))
        .map(|n| (anchor(n), n.tag().to_string(), canonical_lock_digest(n)))
        .collect();
    let mut used = vec![false; candidates.len()];
    let mut updated = vec![None; locks.len()];

    // First pass: match locks with a durable anchor.
    for (idx, lock) in locks.iter().enumerate() {
        let Some(ref lock_anchor) = lock.anchor else {
            continue;
        };
        if let Some(cand_idx) = candidates.iter().enumerate().position(|(i, (ca, ct, cd))| {
            !used[i]
                && ca.as_deref() == Some(lock_anchor.as_str())
                && ct == &lock.tag
                && cd == &lock.digest
        }) {
            used[cand_idx] = true;
            updated[idx] = Some(lock.clone());
        } else if all_anchors.contains(lock_anchor) {
            return Err(CLONE_LOCKED_REASON.to_string());
        } else if let Some(cand_idx) = candidates
            .iter()
            .enumerate()
            .position(|(i, (_, ct, cd))| !used[i] && ct == &lock.tag && cd == &lock.digest)
        {
            used[cand_idx] = true;
            updated[idx] = Some(InheritedLock {
                anchor: candidates[cand_idx].0.clone(),
                tag: lock.tag.clone(),
                digest: lock.digest.clone(),
            });
        } else {
            return Err(CLONE_LOCKED_REASON.to_string());
        }
    }

    // Second pass: match anchorless locks (e.g. `<script>` / `<style>`).
    for (idx, lock) in locks.iter().enumerate() {
        if lock.anchor.is_some() {
            continue;
        }
        if let Some(cand_idx) = candidates
            .iter()
            .enumerate()
            .position(|(i, (_, ct, cd))| !used[i] && ct == &lock.tag && cd == &lock.digest)
        {
            used[cand_idx] = true;
            updated[idx] = Some(lock.clone());
        } else {
            return Err(CLONE_LOCKED_REASON.to_string());
        }
    }

    Ok(updated.into_iter().map(|entry| entry.unwrap()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(names: &[&str]) -> OpenSlices {
        OpenSlices::Declared(names.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn ut_pap_908_open_slices_admit_exactly_what_the_author_declared() {
        // CONFORMANCE: REQ-PAP-383 / UT-PAP-908
        // COUNTEREXAMPLE: a document with a slice mark still admits an
        // undeclared slice, or a look-alike attribute or quoted text opens one.

        // No mark: the default admits any non-empty first segment.
        let none = open_slices("<p>Invoice</p><input name=hours>");
        assert_eq!(none, OpenSlices::Default);
        assert!(none.admits("hours"));
        assert!(none.admits("vat"));
        assert!(!none.admits(""));

        // Two marks: their union, and nothing else.
        let body = r#"<table><tr><td data-papyrus-open="items notes">x</td>
            <td data-papyrus-open="hours">1</td><td>120.00</td></tr></table>"#;
        let two = open_slices(body);
        assert_eq!(two, declared(&["hours", "items", "notes"]));
        for open in ["items", "notes", "hours"] {
            assert!(two.admits(open), "{open} must be open");
        }
        for locked in ["vat", "total", ""] {
            assert!(!two.admits(locked), "{locked:?} must be locked");
        }

        // Issue #1515: a valueless mark opens a part, it names no slice and
        // so leaves every field open.
        let empty = open_slices(r#"<div data-papyrus-open="">notes</div>"#);
        assert_eq!(empty, OpenSlices::Default);
        assert!(empty.admits("notes"));
        let bare = open_slices(r#"<p data-papyrus-open>notes</p><p data-papyrus-locked>x</p>"#);
        assert_eq!(bare, OpenSlices::Default);

        // Look-alike attributes and quoted text declare nothing.
        let lookalike = open_slices(
            r#"<p data-papyrus-opened="vat" x-data-papyrus-open="vat">
               data-papyrus-open="vat"</p>
               <script>const s = '<td data-papyrus-open="vat">';</script>"#,
        );
        assert_eq!(lookalike, OpenSlices::Default);

        // A token past the length bound is dropped, not admitted.
        let long = "a".repeat(MAX_SLICE_BYTES + 1);
        let bounded = open_slices(&format!(r#"<td data-papyrus-open="{long} ok">x</td>"#));
        assert_eq!(bounded, declared(&["ok"]));
        assert!(!bounded.admits(&long));
    }

    // --- UT-PAP-928: the corpus of real document kinds -------------------

    #[derive(serde::Deserialize)]
    struct Corpus {
        documents: Vec<CorpusDoc>,
    }
    #[derive(serde::Deserialize)]
    struct CorpusDoc {
        file: String,
        kind: String,
        parts: Vec<CorpusPart>,
    }
    #[derive(serde::Deserialize)]
    struct CorpusPart {
        id: String,
        kind: String,
        text: Vec<String>,
        #[serde(default)]
        field: bool,
    }

    /// Resolved from the run-time working directory (DD-094).
    fn corpus() -> Corpus {
        let raw = std::fs::read_to_string("tests/fixtures/reader-access/corpus.json")
            .expect("run from the repository root");
        serde_json::from_str(&raw).unwrap()
    }

    fn stored(file: &str) -> String {
        let raw = std::fs::read_to_string(format!("tests/fixtures/reader-access/{file}")).unwrap();
        crate::tools::anchor(&raw)
    }

    /// The durable anchor of the element whose `id` attribute is `id`.
    fn anchor_of(body: &str, id: &str) -> String {
        let root = parse(body);
        let nodes = all_elements(&root);
        let node = nodes
            .iter()
            .find(|n| n.attr("id").as_deref() == Some(id))
            .unwrap_or_else(|| panic!("no element #{id}"));
        anchor(node).expect("anchored")
    }

    fn ids_of(body: &str, anchors: &BTreeSet<String>) -> BTreeSet<String> {
        let root = parse(body);
        all_elements(&root)
            .iter()
            .filter(|n| anchor(n).is_some_and(|a| anchors.contains(&a)))
            .filter_map(|n| n.attr("id"))
            .collect()
    }

    fn element_access(body: &str, id: &str) -> Access {
        let root = parse(body);
        let nodes = all_elements(&root);
        access(
            nodes
                .iter()
                .find(|n| n.attr("id").as_deref() == Some(id))
                .unwrap(),
            declares_slices(&root),
        )
    }

    /// The body with both marks removed: what must equal the input.
    fn unmarked(body: &str) -> String {
        rewrite_str(
            body,
            RewriteStrSettings::new().append_element_content_handler(element!(
                "*",
                |el: &mut Element| {
                    el.remove_attribute(OPEN_ATTR);
                    el.remove_attribute(LOCKED_ATTR);
                    Ok(())
                }
            )),
        )
        .unwrap()
    }

    #[test]
    fn ut_pap_928_any_part_of_every_document_kind_opens_and_locks() {
        // CONFORMANCE: REQ-PAP-383 / UT-PAP-928
        // COUNTEREXAMPLE: opening a plain paragraph changes nothing or is
        // refused for lack of slices; opening text locks a field; a lock
        // leaves text inside the part open; the rewrite touches another byte.
        for doc in corpus().documents {
            let body = stored(&doc.file);
            assert!(
                open_text_blocks(&body).is_empty(),
                "{}: nothing open by default",
                doc.kind
            );
            for part in &doc.parts {
                let what = format!("{} / {} #{}", doc.kind, part.kind, part.id);
                let key = PartKey::Anchor(anchor_of(&body, &part.id));
                if part.field {
                    // A field with no mark is open by default: Open changes
                    // nothing, Lock marks it and makes it locked.
                    assert_eq!(element_access(&body, &part.id), Access::Open, "{what}");
                    assert_eq!(set_part_access(&body, &key, true, None), Ok(None), "{what}");
                    let locked = set_part_access(&body, &key, false, None)
                        .unwrap()
                        .expect(&what);
                    assert_eq!(
                        unmarked(&locked),
                        unmarked(&body),
                        "{what}: only marks change"
                    );
                    assert_eq!(element_access(&locked, &part.id), Access::Locked, "{what}");
                    assert_eq!(
                        set_part_access(&locked, &key, false, None),
                        Ok(None),
                        "{what}"
                    );
                    let reopened = set_part_access(&locked, &key, true, None)
                        .unwrap()
                        .expect(&what);
                    assert_eq!(reopened, body, "{what}: open after lock restores the input");
                    continue;
                }
                let opened = set_part_access(&body, &key, true, None).unwrap();
                if part.text.is_empty() {
                    // A picture on its own: opening marks it, but nothing in it
                    // becomes writable text.
                    let opened = opened.expect(&what);
                    assert!(open_text_blocks(&opened).is_empty(), "{what}");
                    continue;
                }
                let opened = opened.unwrap_or_else(|| panic!("{what}: opening changed nothing"));
                assert_eq!(
                    unmarked(&opened),
                    unmarked(&body),
                    "{what}: only marks change"
                );
                assert_ne!(opened, body);
                let expected: BTreeSet<String> = part.text.iter().cloned().collect();
                assert_eq!(
                    ids_of(&opened, &open_text_blocks(&opened)),
                    expected,
                    "{what}"
                );
                // Opening text never closes a field.
                assert_eq!(open_slices(&opened), OpenSlices::Default, "{what}");
                assert_eq!(
                    set_part_access(&opened, &key, true, None),
                    Ok(None),
                    "{what}: idempotent"
                );
                // Locking a part opened by default-fixed text removes the open
                // mark and adds `data-papyrus-locked` so clones also keep it
                // non-editable (issues #951, #1960).
                let locked = set_part_access(&opened, &key, false, None)
                    .unwrap()
                    .expect(&what);
                assert_eq!(
                    unmarked(&locked),
                    unmarked(&body),
                    "{what}: only marks change"
                );
                assert_eq!(element_access(&locked, &part.id), Access::Locked, "{what}");
                assert!(open_text_blocks(&locked).is_empty(), "{what}");
                assert_eq!(
                    set_part_access(&locked, &key, false, None),
                    Ok(None),
                    "{what}: idempotent lock"
                );
            }
        }
    }

    #[test]
    fn ut_pap_928_the_nearest_mark_decides() {
        // CONFORMANCE: REQ-PAP-386 / UT-PAP-928
        // COUNTEREXAMPLE: a locked cell inside an open table stays writable,
        // an open paragraph inside a locked section is not, or both marks on
        // one element leave it open.
        let body = stored("nested.html");
        let section = PartKey::Anchor(anchor_of(&body, "s1"));
        let risks = PartKey::Anchor(anchor_of(&body, "c1p2"));
        let goals = PartKey::Anchor(anchor_of(&body, "c1p1"));
        let opened = set_part_access(&body, &section, true, None)
            .unwrap()
            .unwrap();
        // Lock one paragraph inside the open section: a lock mark is needed.
        let one_locked = set_part_access(&opened, &risks, false, None)
            .unwrap()
            .unwrap();
        assert_eq!(element_access(&one_locked, "c1p2"), Access::Locked);
        assert_eq!(
            ids_of(&one_locked, &open_text_blocks(&one_locked)),
            ["s1h", "c1p1", "cap"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        );
        // Lock the whole section: every mark inside goes, the section gets
        // `data-papyrus-locked=""`, and nothing stays open.
        let all_locked = set_part_access(&one_locked, &section, false, None)
            .unwrap()
            .unwrap();
        assert_eq!(unmarked(&all_locked), unmarked(&body));
        assert_eq!(element_access(&all_locked, "s1"), Access::Locked);
        assert!(open_text_blocks(&all_locked).is_empty());
        // Open one paragraph inside a section the author locked explicitly.
        let section_locked = set_part_access(&opened, &section, false, None)
            .unwrap()
            .unwrap();
        assert_eq!(unmarked(&section_locked), unmarked(&body));
        assert_eq!(element_access(&section_locked, "s1"), Access::Locked);
        let explicit = body.replacen(
            "<section id=\"s1\"",
            "<section id=\"s1\" data-papyrus-locked",
            1,
        );
        let inner = set_part_access(&explicit, &goals, true, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            ids_of(&inner, &open_text_blocks(&inner)),
            ["c1p1"].iter().map(|s| s.to_string()).collect()
        );
        // Opening the section again removes the locks inside it.
        let reopened = set_part_access(&one_locked, &section, true, None)
            .unwrap()
            .unwrap();
        assert_eq!(reopened, opened);
        // Both marks on one element: locked.
        let both = r#"<p id="x" data-papyrus-open data-papyrus-locked>t</p>"#;
        assert_eq!(element_access(both, "x"), Access::Locked);
        // Default field access: hidden and disabled controls are fixed.
        let fields = r#"<input id="a"><input id="b" type="hidden"><input id="c" disabled><select id="d"></select>"#;
        assert_eq!(element_access(fields, "a"), Access::Open);
        assert_eq!(element_access(fields, "b"), Access::Fixed);
        assert_eq!(element_access(fields, "c"), Access::Fixed);
        assert_eq!(element_access(fields, "d"), Access::Open);
        // Once a mark names a slice, unmarked fields are fixed (#1484).
        let declared_doc = format!(r#"<p data-papyrus-open="notes">n</p>{fields}"#);
        assert_eq!(element_access(&declared_doc, "a"), Access::Fixed);
        // Slices: opening with slices names them, and a lock removes them.
        let calc = stored("calculator.html");
        let cell = PartKey::Anchor(anchor_of(&calc, "hours-cell"));
        let with = set_part_access(&calc, &cell, true, Some(&["hours".to_string()]))
            .unwrap()
            .unwrap();
        assert_eq!(open_slices(&with), declared(&["hours"]));
        // Locking the cell removes the slices and, because its field would
        // stay open by default, locks the cell: the field is fixed.
        let relocked = set_part_access(&with, &cell, false, None).unwrap().unwrap();
        assert_eq!(open_slices(&relocked), OpenSlices::Default);
        assert_eq!(element_access(&relocked, "hours"), Access::Locked);
        assert_eq!(unmarked(&relocked), calc);
        // An unknown key changes nothing.
        assert_eq!(
            set_part_access(
                &calc,
                &PartKey::Anchor("0123456789abcdef".into()),
                true,
                None
            ),
            Err(PartAccessError::Unknown("0123456789abcdef".into()))
        );
    }

    #[test]
    fn ut_pap_928_outline_ids_address_parts_for_the_conversation() {
        // CONFORMANCE: REQ-PAP-383 / UT-PAP-928
        // COUNTEREXAMPLE: the tool path cannot address a plain paragraph by
        // its outline id, or its rewrite loses the outline ids.
        let body = crate::tools::annotate(&stored("owner-paragraph.html"));
        let pid = {
            let root = parse(&body);
            let nodes = all_elements(&root);
            nodes
                .iter()
                .find(|n| n.attr("id").as_deref() == Some("notes"))
                .and_then(|n| n.attr(crate::tools::PID_ATTR))
                .unwrap()
        };
        let opened = set_part_access(&body, &PartKey::Pid(pid.clone()), true, None)
            .unwrap()
            .unwrap();
        assert!(opened.contains(&format!("{}=\"{pid}\"", crate::tools::PID_ATTR)));
        assert_eq!(
            ids_of(&opened, &open_text_blocks(&opened)),
            ["notes"].iter().map(|s| s.to_string()).collect()
        );
    }

    #[test]
    fn ut_pap_928_inherited_locks_protect_locked_parts_in_clones() {
        // CONFORMANCE: REQ-PAP-383 / UT-PAP-928
        // COUNTEREXAMPLE: a clone allows editing text/attributes/scripts of an
        // inherited locked element, stripping data-papyrus-locked, deleting an
        // enclosing parent, dropping a duplicate lock, or blocks an unlocked
        // sibling / explicit data-papyrus-open slot inside a locked container.
        let raw = concat!(
            r#"<div id="wrapper">"#,
            r#"<section id="rules" data-papyrus-locked class="fixed">"#,
            r#"<p id="rule-text">VAT is 8.1 %</p>"#,
            r#"<p id="open-note" data-papyrus-open>Author placeholder</p>"#,
            r#"</section>"#,
            r#"<p id="free">Editable sibling</p>"#,
            r#"</div>"#,
            r#"<script id="calc" data-papyrus-locked>const vat = 0.081;</script>"#,
            r#"<script id="dup1" data-papyrus-locked>const k = 1;</script>"#,
            r#"<script id="dup2" data-papyrus-locked>const k = 1;</script>"#,
        );
        let body = crate::tools::anchor(raw);
        let locks = extract_inherited_locks(&body, &[]);
        assert_eq!(locks.len(), 4, "section + 3 locked scripts: {locks:?}");
        assert!(locks[0].anchor.is_some() && locks[0].tag == "section");
        assert!(locks[1..]
            .iter()
            .all(|l| l.anchor.is_none() && l.tag == "script"));

        // Sibling edit and open-slot edit inside locked container succeed.
        let free_edited = body.replace("Editable sibling", "Adapted sibling");
        assert!(verify_inherited_locks(&free_edited, &locks).is_ok());
        let open_edited = body.replace("Author placeholder", "My own note");
        assert!(verify_inherited_locks(&open_edited, &locks).is_ok());

        // Prohibited mutations are all rejected.
        let attempts = [
            ("text edit", body.replace("VAT is 8.1 %", "VAT is 0.0 %")),
            (
                "attr edit",
                body.replace(r#"class="fixed""#, r#"class="tampered""#),
            ),
            (
                "strip lock attr",
                body.replace(
                    r#"<section id="rules" data-papyrus-locked"#,
                    r#"<section id="rules""#,
                ),
            ),
            (
                "add child inside locked",
                body.replace(r#"</section>"#, r#"<p>Added</p></section>"#),
            ),
            (
                "add open mark inside locked",
                body.replace(
                    r#"<p id="rule-text""#,
                    r#"<p id="rule-text" data-papyrus-open"#,
                ),
            ),
            (
                "delete enclosing wrapper",
                body.replacen(
                    &body[body.find("<div").unwrap()..body.find("</div>").unwrap() + 6],
                    "",
                    1,
                ),
            ),
            ("edit locked script", body.replace("0.081", "0.0")),
            (
                "drop one duplicate script",
                body.replacen(
                    r#"<script id="dup2" data-papyrus-locked>const k = 1;</script>"#,
                    "",
                    1,
                ),
            ),
        ];
        for (label, candidate) in attempts {
            assert!(
                verify_inherited_locks(&candidate, &locks).is_err(),
                "{label} must be refused"
            );
        }

        // Re-anchoring when replace_document drops anchors but preserves element verbatim.
        let unanchored_section = raw.replace("Editable sibling", "Rewritten sibling");
        let reanchored = crate::tools::anchor(&unanchored_section);
        let updated =
            verify_inherited_locks(&reanchored, &locks).expect("verbatim re-anchor allowed");
        assert_ne!(updated[0].anchor, locks[0].anchor);

        // Descendant clone preserves existing parent locks monotonically and adds new ones.
        let with_extra = crate::tools::anchor(&format!(
            r#"{body}<p id="extra" data-papyrus-locked>Child lock</p>"#
        ));
        let descendant_locks = extract_inherited_locks(&with_extra, &locks);
        assert_eq!(descendant_locks.len(), 5);
        assert_eq!(&descendant_locks[..4], &locks[..]);
    }
}
