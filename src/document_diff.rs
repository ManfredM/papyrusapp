//! Pure Rust offline structured and visual document diff engine (REQ-PAP-467, DET-PAP-491).
//!
//! Compares two verified document states (`from` -> `to`) without calling any model
//! and without ever emitting raw HTML/CSS/JS diffs. Proof blocks and runtime scripts
//! are stripped before comparison so cryptographic signatures never pollute content diffs.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use html5ever::tokenizer::{
    states::RawKind, BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

const DIFF_DEADLINE: Duration = Duration::from_millis(500);
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

#[derive(Debug, Clone)]
pub struct DiffInput {
    pub label: String,
    pub title: String,
    pub design: String,
    pub body_html: String,
    pub rendered_body_html: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TextPair {
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiffChangeKind {
    Added,
    Removed,
    Modified,
    Style,
    Image,
    Table,
    Script,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct DiffStats {
    pub total_changes: usize,
    pub words_added: usize,
    pub words_removed: usize,
    pub sections_changed: usize,
    pub style_changed: bool,
    pub media_changed: bool,
    pub script_changed: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiffChange {
    pub id: usize,
    pub kind: DiffChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_element_id: Option<String>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StructuredDiff {
    pub from_label: String,
    pub to_label: String,
    pub identical: bool,
    pub stats: DiffStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_change: Option<TextPair>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub design_change: Option<TextPair>,
    pub changes: Vec<DiffChange>,
    pub rendered_diff_html: String,
}

impl StructuredDiff {
    /// Bounded, plain-language summary for `compare_versions` model tool output.
    pub fn format_for_model(&self, offset: usize, budget: usize) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "Comparison: {} -> {}",
            self.from_label, self.to_label
        ));
        if self.identical {
            lines.push("No differences found; the two versions match.".to_string());
        } else {
            lines.push(format!(
                "Summary: {} change(s), +{} word(s), -{} word(s), {} section(s) affected, style_changed={}, media_changed={}, script_changed={}",
                self.stats.total_changes,
                self.stats.words_added,
                self.stats.words_removed,
                self.stats.sections_changed,
                self.stats.style_changed,
                self.stats.media_changed,
                self.stats.script_changed,
            ));
            if let Some(title) = &self.title_change {
                lines.push(format!(
                    "- Title changed: \"{}\" -> \"{}\"",
                    title.before, title.after
                ));
            }
            if let Some(design) = &self.design_change {
                lines.push(format!(
                    "- Style changed: {} -> {}",
                    design.before, design.after
                ));
            }
            for change in &self.changes {
                let sec = change
                    .section
                    .as_deref()
                    .map(|s| format!(" [{s}]"))
                    .unwrap_or_default();
                let elem = change
                    .current_element_id
                    .as_deref()
                    .map(|id| format!(" (element {id})"))
                    .unwrap_or_default();
                lines.push(format!(
                    "#{id} [{kind:?}]{sec}{elem}: {summary}",
                    id = change.id,
                    kind = change.kind,
                    summary = change.summary,
                ));
                if let Some(before) = &change.before_text {
                    lines.push(format!("  Before: {}", truncate_chars(before, 400)));
                }
                if let Some(after) = &change.after_text {
                    lines.push(format!("  After:  {}", truncate_chars(after, 400)));
                }
            }
        }
        let full = lines.join("\n");
        slice_utf8_page(&full, offset, budget)
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn slice_utf8_page(text: &str, offset: usize, budget: usize) -> String {
    if offset >= text.len() {
        return "(end of comparison)".to_string();
    }
    let start = floor_char_boundary(text, offset);
    let end = floor_char_boundary(text, start.saturating_add(budget).min(text.len()));
    let mut out = text[start..end].to_string();
    if end < text.len() {
        out.push_str(&format!("\n\n[continued: pass offset={end} to read more]"));
    }
    out
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[derive(Debug, Clone)]
enum Node {
    Element {
        tag: String,
        attrs: HashMap<String, String>,
        children: Vec<Node>,
    },
    Text(String),
}

type DomStackEntry = (String, HashMap<String, String>, Vec<Node>);

struct DomBuilder {
    stack: std::cell::RefCell<Vec<DomStackEntry>>,
    roots: std::cell::RefCell<Vec<Node>>,
}

impl DomBuilder {
    fn new() -> Self {
        Self {
            stack: std::cell::RefCell::new(Vec::new()),
            roots: std::cell::RefCell::new(Vec::new()),
        }
    }

    fn push_node(&self, node: Node) {
        let mut stack = self.stack.borrow_mut();
        if let Some((_, _, children)) = stack.last_mut() {
            children.push(node);
        } else {
            self.roots.borrow_mut().push(node);
        }
    }
}

impl TokenSink for DomBuilder {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        match token {
            Token::TagToken(tag) => {
                let name = tag.name.to_ascii_lowercase();
                if tag.kind == TagKind::StartTag {
                    let mut attrs = HashMap::new();
                    for attr in &tag.attrs {
                        attrs.insert(
                            attr.name.local.to_ascii_lowercase().to_string(),
                            attr.value.to_string(),
                        );
                    }
                    if VOID_TAGS.contains(&name.as_str()) || tag.self_closing {
                        self.push_node(Node::Element {
                            tag: name.to_string(),
                            attrs,
                            children: Vec::new(),
                        });
                        return TokenSinkResult::Continue;
                    }
                    let raw = match name.as_str() {
                        "script" => Some(RawKind::ScriptData),
                        "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                            Some(RawKind::Rawtext)
                        }
                        "textarea" | "title" => Some(RawKind::Rcdata),
                        _ => None,
                    };
                    self.stack
                        .borrow_mut()
                        .push((name.to_string(), attrs, Vec::new()));
                    if let Some(kind) = raw {
                        return TokenSinkResult::RawData(kind);
                    }
                } else {
                    let mut stack = self.stack.borrow_mut();
                    if let Some(pos) = stack.iter().rposition(|(t, _, _)| name == *t) {
                        while stack.len() > pos {
                            let (t, a, c) = stack.pop().unwrap();
                            let node = Node::Element {
                                tag: t,
                                attrs: a,
                                children: c,
                            };
                            if let Some((_, _, parent_children)) = stack.last_mut() {
                                parent_children.push(node);
                            } else {
                                self.roots.borrow_mut().push(node);
                            }
                        }
                    }
                }
            }
            Token::CharacterTokens(chars) => {
                self.push_node(Node::Text(chars.to_string()));
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn parse_fragment(html: &str) -> Vec<Node> {
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let tokenizer = Tokenizer::new(DomBuilder::new(), Default::default());
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    let mut stack = tokenizer.sink.stack.borrow_mut();
    while let Some((t, a, c)) = stack.pop() {
        let node = Node::Element {
            tag: t,
            attrs: a,
            children: c,
        };
        if let Some((_, _, parent_children)) = stack.last_mut() {
            parent_children.push(node);
        } else {
            tokenizer.sink.roots.borrow_mut().push(node);
        }
    }
    drop(stack);
    tokenizer.sink.roots.take()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_hidden_attrs(attrs: &HashMap<String, String>) -> bool {
    attrs.contains_key("hidden")
        || attrs.contains_key("data-papyrus-hidden")
        || attrs
            .get("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn find_selected_option_text(nodes: &[Node]) -> (Option<String>, Option<String>) {
    let mut selected = None;
    let mut first = None;
    for node in nodes {
        if let Node::Element {
            tag,
            attrs,
            children,
        } = node
        {
            if is_hidden_attrs(attrs) {
                continue;
            }
            if tag == "option" {
                let text = inner_text(node);
                if first.is_none() && !text.is_empty() {
                    first = Some(text.clone());
                }
                if attrs.contains_key("selected") && selected.is_none() {
                    selected = Some(text);
                }
            } else {
                let (sub_sel, sub_first) = find_selected_option_text(children);
                if selected.is_none() {
                    selected = sub_sel;
                }
                if first.is_none() {
                    first = sub_first;
                }
            }
        }
    }
    (selected, first)
}

fn extract_control_text(tag: &str, attrs: &HashMap<String, String>, children: &[Node]) -> String {
    match tag {
        "input" => {
            let input_type = attrs
                .get("type")
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if input_type == "hidden" {
                return String::new();
            }
            if input_type == "checkbox" || input_type == "radio" {
                return if attrs.contains_key("checked") {
                    "checked".to_string()
                } else {
                    "unchecked".to_string()
                };
            }
            attrs
                .get("value")
                .map(|v| normalize_ws(v))
                .unwrap_or_default()
        }
        "textarea" => {
            let mut raw = String::new();
            for ch in children {
                if let Node::Text(t) = ch {
                    raw.push_str(t);
                }
            }
            normalize_ws(&raw)
        }
        "select" => {
            let (selected, first) = find_selected_option_text(children);
            selected.or(first).unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn format_control_block_text(attrs: &HashMap<String, String>, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let label = attrs
        .get("aria-label")
        .or_else(|| attrs.get("name"))
        .map(|s| normalize_ws(s))
        .filter(|s| !s.is_empty());
    match label {
        Some(lbl) => format!("{lbl}: {value}"),
        None => value.to_string(),
    }
}

fn inner_text(node: &Node) -> String {
    let mut out = String::new();
    fn walk(n: &Node, out: &mut String) {
        match n {
            Node::Text(t) => {
                if !out.is_empty() && !out.ends_with(' ') && !t.starts_with(char::is_whitespace) {
                    out.push(' ');
                }
                out.push_str(t);
            }
            Node::Element {
                tag,
                attrs,
                children,
            } => {
                if matches!(tag.as_str(), "script" | "style") || is_hidden_attrs(attrs) {
                    return;
                }
                if tag == "br" {
                    out.push(' ');
                    return;
                }
                if matches!(tag.as_str(), "input" | "select") {
                    let val = extract_control_text(tag, attrs, children);
                    if !val.is_empty() {
                        if !out.is_empty() && !out.ends_with(' ') {
                            out.push(' ');
                        }
                        out.push_str(&val);
                    }
                    return;
                }
                for child in children {
                    walk(child, out);
                }
            }
        }
    }
    walk(node, &mut out);
    normalize_ws(&out)
}

fn serialize_svg(node: &Node) -> String {
    fn walk(n: &Node, out: &mut String) {
        match n {
            Node::Text(t) => out.push_str(&html_escape(t)),
            Node::Element {
                tag,
                attrs,
                children,
            } => {
                if tag == "script" {
                    return;
                }
                out.push('<');
                out.push_str(tag);
                let mut keys: Vec<_> = attrs.keys().collect();
                keys.sort();
                for k in keys {
                    if k.starts_with("on") || k == "data-pid" {
                        continue;
                    }
                    let v = &attrs[k];
                    if (k == "href" || k == "xlink:href")
                        && v.trim().to_ascii_lowercase().starts_with("javascript:")
                    {
                        continue;
                    }
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    out.push_str(&html_attr_escape(v));
                    out.push('"');
                }
                out.push('>');
                if !VOID_TAGS.contains(&tag.as_str()) {
                    for ch in children {
                        walk(ch, out);
                    }
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
        }
    }
    let mut out = String::new();
    walk(node, &mut out);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BlockKind {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        tag: String,
        text: String,
    },
    ListItem {
        text: String,
    },
    Table {
        rows: Vec<Vec<String>>,
    },
    Media {
        tag: String,
        alt: String,
        digest: String,
        preview_html: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct ExtractedBlock {
    section: Option<String>,
    element_id: Option<String>,
    kind: BlockKind,
    match_key: String,
}

#[derive(Debug)]
struct ExtractedDoc {
    blocks: Vec<ExtractedBlock>,
    inline_styles: Vec<String>,
    inline_scripts: Vec<String>,
}

fn extract_doc(body_html: &str) -> ExtractedDoc {
    let roots = parse_fragment(body_html);
    let mut out = ExtractedDoc {
        blocks: Vec::new(),
        inline_styles: Vec::new(),
        inline_scripts: Vec::new(),
    };
    let mut current_section: Option<String> = None;

    fn extract_element_id(attrs: &HashMap<String, String>) -> Option<String> {
        attrs
            .get("data-pid")
            .or_else(|| attrs.get("data-papyrus-id"))
            .cloned()
    }

    fn safe_img_preview(attrs: &HashMap<String, String>) -> Option<String> {
        let src = attrs.get("src")?;
        let trimmed = src.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("data:image/") {
            let alt = attrs.get("alt").map(String::as_str).unwrap_or("");
            return Some(format!(
                "<img class=\"papyrus-diff-thumb\" src=\"{}\" alt=\"{}\">",
                html_attr_escape(trimmed),
                html_attr_escape(alt)
            ));
        }
        None
    }

    fn extract_table_rows(node: &Node) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        fn walk_rows(n: &Node, rows: &mut Vec<Vec<String>>) {
            if let Node::Element { tag, children, .. } = n {
                if tag == "tr" {
                    let mut cells = Vec::new();
                    for ch in children {
                        if let Node::Element { tag: ctag, .. } = ch {
                            if matches!(ctag.as_str(), "td" | "th") {
                                cells.push(inner_text(ch));
                            }
                        }
                    }
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                    return;
                }
                for ch in children {
                    walk_rows(ch, rows);
                }
            }
        }
        walk_rows(node, &mut rows);
        rows
    }

    fn walk(
        nodes: &[Node],
        out: &mut ExtractedDoc,
        current_section: &mut Option<String>,
        fallback_elem_id: Option<&str>,
    ) {
        for node in nodes {
            match node {
                Node::Text(t) => {
                    let norm = normalize_ws(t);
                    if !norm.is_empty() {
                        out.blocks.push(ExtractedBlock {
                            section: current_section.clone(),
                            element_id: fallback_elem_id.map(str::to_string),
                            match_key: format!("p:{norm}"),
                            kind: BlockKind::Paragraph {
                                tag: "p".into(),
                                text: norm,
                            },
                        });
                    }
                }
                Node::Element {
                    tag,
                    attrs,
                    children,
                } => {
                    if is_hidden_attrs(attrs) {
                        continue;
                    }
                    let elem_id =
                        extract_element_id(attrs).or_else(|| fallback_elem_id.map(str::to_string));
                    if tag == "script" {
                        if attrs.contains_key("data-papyrus-proof")
                            || attrs.contains_key("data-papyrus-state")
                            || attrs.get("type").is_some_and(|t| {
                                t == "application/papyrus-ledger+json"
                                    || t.eq_ignore_ascii_case("application/json")
                            })
                        {
                            continue;
                        }
                        let mut raw = String::new();
                        for ch in children {
                            if let Node::Text(t) = ch {
                                raw.push_str(t);
                            }
                        }
                        let norm = normalize_ws(&raw);
                        if !norm.is_empty() {
                            out.inline_scripts.push(sha256_hex(norm.as_bytes()));
                        }
                        continue;
                    }
                    if tag == "style" {
                        let mut raw = String::new();
                        for ch in children {
                            if let Node::Text(t) = ch {
                                raw.push_str(t);
                            }
                        }
                        let norm = normalize_ws(&raw);
                        if !norm.is_empty() {
                            out.inline_styles.push(sha256_hex(norm.as_bytes()));
                        }
                        continue;
                    }
                    match tag.as_str() {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                            let level = tag[1..].parse::<u8>().unwrap_or(2);
                            let text = inner_text(node);
                            if !text.is_empty() {
                                *current_section = Some(text.clone());
                                out.blocks.push(ExtractedBlock {
                                    section: current_section.clone(),
                                    element_id: elem_id,
                                    match_key: format!("h{level}:{text}"),
                                    kind: BlockKind::Heading { level, text },
                                });
                            }
                        }
                        "table" => {
                            let rows = extract_table_rows(node);
                            if !rows.is_empty() {
                                let flat = rows
                                    .iter()
                                    .map(|r| r.join(" | "))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                out.blocks.push(ExtractedBlock {
                                    section: current_section.clone(),
                                    element_id: elem_id,
                                    match_key: format!("table:{}", sha256_hex(flat.as_bytes())),
                                    kind: BlockKind::Table { rows },
                                });
                            }
                        }
                        "img" => {
                            let alt = attrs
                                .get("alt")
                                .map(|s| normalize_ws(s))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "Image".to_string());
                            let src = attrs.get("src").map(String::as_str).unwrap_or("");
                            let digest = sha256_hex(format!("{src}\0{alt}").as_bytes());
                            let preview_html = safe_img_preview(attrs);
                            out.blocks.push(ExtractedBlock {
                                section: current_section.clone(),
                                element_id: elem_id,
                                match_key: format!("img:{digest}"),
                                kind: BlockKind::Media {
                                    tag: "img".into(),
                                    alt,
                                    digest,
                                    preview_html,
                                },
                            });
                        }
                        "svg" => {
                            let svg_html = serialize_svg(node);
                            let digest = sha256_hex(svg_html.as_bytes());
                            let alt = attrs
                                .get("aria-label")
                                .map(|s| normalize_ws(s))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "Vector graphic".to_string());
                            out.blocks.push(ExtractedBlock {
                                section: current_section.clone(),
                                element_id: elem_id,
                                match_key: format!("svg:{digest}"),
                                kind: BlockKind::Media {
                                    tag: "svg".into(),
                                    alt,
                                    digest,
                                    preview_html: Some(format!(
                                        "<div class=\"papyrus-diff-thumb-svg\">{svg_html}</div>"
                                    )),
                                },
                            });
                        }
                        "li" => {
                            let text = inner_text(node);
                            if !text.is_empty() {
                                out.blocks.push(ExtractedBlock {
                                    section: current_section.clone(),
                                    element_id: elem_id,
                                    match_key: format!("li:{text}"),
                                    kind: BlockKind::ListItem { text },
                                });
                            }
                        }
                        "input" | "textarea" | "select" => {
                            let val = extract_control_text(tag, attrs, children);
                            let text = format_control_block_text(attrs, &val);
                            if !text.is_empty() {
                                out.blocks.push(ExtractedBlock {
                                    section: current_section.clone(),
                                    element_id: elem_id,
                                    match_key: format!("{tag}:{text}"),
                                    kind: BlockKind::Paragraph {
                                        tag: "p".into(),
                                        text,
                                    },
                                });
                            }
                        }
                        "p" | "blockquote" | "pre" | "figcaption" | "summary" => {
                            let text = inner_text(node);
                            if !text.is_empty() {
                                out.blocks.push(ExtractedBlock {
                                    section: current_section.clone(),
                                    element_id: elem_id,
                                    match_key: format!("{tag}:{text}"),
                                    kind: BlockKind::Paragraph {
                                        tag: tag.clone(),
                                        text,
                                    },
                                });
                            }
                        }
                        _ => {
                            walk(children, out, current_section, elem_id.as_deref());
                        }
                    }
                }
            }
        }
    }

    walk(&roots, &mut out, &mut current_section, None);
    out
}

fn block_text(kind: &BlockKind) -> Option<&str> {
    match kind {
        BlockKind::Heading { text, .. }
        | BlockKind::Paragraph { text, .. }
        | BlockKind::ListItem { text } => Some(text.as_str()),
        _ => None,
    }
}

fn word_tokens(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}

fn word_diff_counts(before: &str, after: &str, deadline: Instant) -> (usize, usize, String) {
    let old_words = word_tokens(before);
    let new_words = word_tokens(after);
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old_words,
        &new_words,
        Some(deadline),
    );
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut html = String::new();
    for op in ops {
        match op.as_tag_tuple() {
            (similar::DiffTag::Equal, r, _) => {
                if !html.is_empty() {
                    html.push(' ');
                }
                html.push_str(&html_escape(&old_words[r].join(" ")));
            }
            (similar::DiffTag::Delete, r, _) => {
                removed += r.len();
                if !html.is_empty() {
                    html.push(' ');
                }
                html.push_str("<del class=\"papyrus-diff-del\">");
                html.push_str(&html_escape(&old_words[r].join(" ")));
                html.push_str("</del>");
            }
            (similar::DiffTag::Insert, _, r) => {
                added += r.len();
                if !html.is_empty() {
                    html.push(' ');
                }
                html.push_str("<ins class=\"papyrus-diff-ins\">");
                html.push_str(&html_escape(&new_words[r].join(" ")));
                html.push_str("</ins>");
            }
            (similar::DiffTag::Replace, old_r, new_r) => {
                removed += old_r.len();
                added += new_r.len();
                if !html.is_empty() {
                    html.push(' ');
                }
                html.push_str("<del class=\"papyrus-diff-del\">");
                html.push_str(&html_escape(&old_words[old_r].join(" ")));
                html.push_str("</del> <ins class=\"papyrus-diff-ins\">");
                html.push_str(&html_escape(&new_words[new_r].join(" ")));
                html.push_str("</ins>");
            }
        }
    }
    (added, removed, html)
}

fn render_block_clean(block: &ExtractedBlock) -> String {
    match &block.kind {
        BlockKind::Heading { level, text } => {
            format!("<h{level}>{}</h{level}>", html_escape(text))
        }
        BlockKind::Paragraph { tag, text } => {
            let safe_tag = match tag.as_str() {
                "blockquote" | "pre" | "figcaption" | "summary" => tag.as_str(),
                _ => "p",
            };
            format!("<{safe_tag}>{}</{safe_tag}>", html_escape(text))
        }
        BlockKind::ListItem { text } => format!("<ul><li>{}</li></ul>", html_escape(text)),
        BlockKind::Table { rows } => {
            let mut out = String::from("<table class=\"papyrus-diff-table\">");
            for row in rows {
                out.push_str("<tr>");
                for cell in row {
                    out.push_str("<td>");
                    out.push_str(&html_escape(cell));
                    out.push_str("</td>");
                }
                out.push_str("</tr>");
            }
            out.push_str("</table>");
            out
        }
        BlockKind::Media {
            alt, preview_html, ..
        } => {
            let inner = preview_html
                .as_deref()
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "<span class=\"papyrus-diff-media-label\">{}</span>",
                        html_escape(alt)
                    )
                });
            format!(
                "<figure class=\"papyrus-diff-media\">{inner}<figcaption>{}</figcaption></figure>",
                html_escape(alt)
            )
        }
    }
}

fn render_table_diff(before: &[Vec<String>], after: &[Vec<String>]) -> String {
    let rows = before.len().max(after.len());
    let mut out = String::from("<table class=\"papyrus-diff-table\">");
    for r in 0..rows {
        let old_row = before.get(r);
        let new_row = after.get(r);
        let cols = old_row.map_or(0, Vec::len).max(new_row.map_or(0, Vec::len));
        out.push_str("<tr>");
        for c in 0..cols {
            let old_cell = old_row.and_then(|row| row.get(c)).map(String::as_str);
            let new_cell = new_row.and_then(|row| row.get(c)).map(String::as_str);
            match (old_cell, new_cell) {
                (Some(a), Some(b)) if a == b => {
                    out.push_str(&format!("<td>{}</td>", html_escape(b)));
                }
                (Some(a), Some(b)) => {
                    out.push_str(&format!(
                        "<td class=\"papyrus-diff-cell-changed\"><del class=\"papyrus-diff-del\">{}</del> <ins class=\"papyrus-diff-ins\">{}</ins></td>",
                        html_escape(a),
                        html_escape(b),
                    ));
                }
                (None, Some(b)) => {
                    out.push_str(&format!(
                        "<td class=\"papyrus-diff-cell-added\"><ins class=\"papyrus-diff-ins\">{}</ins></td>",
                        html_escape(b),
                    ));
                }
                (Some(a), None) => {
                    out.push_str(&format!(
                        "<td class=\"papyrus-diff-cell-removed\"><del class=\"papyrus-diff-del\">{}</del></td>",
                        html_escape(a),
                    ));
                }
                (None, None) => out.push_str("<td></td>"),
            }
        }
        out.push_str("</tr>");
    }
    out.push_str("</table>");
    out
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn html_attr_escape(text: &str) -> String {
    html_escape(text)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Compare two verified document states offline and produce both structured JSON
/// and a static, script-free rendered visual diff HTML document.
pub fn diff_documents(from: &DiffInput, to: &DiffInput) -> StructuredDiff {
    let deadline = Instant::now() + DIFF_DEADLINE;
    let mut old_doc = extract_doc(
        from.rendered_body_html
            .as_deref()
            .unwrap_or(&from.body_html),
    );
    if from.rendered_body_html.is_some() {
        let src = extract_doc(&from.body_html);
        old_doc.inline_styles = src.inline_styles;
        old_doc.inline_scripts = src.inline_scripts;
    }
    let mut new_doc = extract_doc(to.rendered_body_html.as_deref().unwrap_or(&to.body_html));
    if to.rendered_body_html.is_some() {
        let src = extract_doc(&to.body_html);
        new_doc.inline_styles = src.inline_styles;
        new_doc.inline_scripts = src.inline_scripts;
    }

    let mut changes = Vec::new();
    let mut stats = DiffStats::default();
    let mut sections_seen = std::collections::HashSet::<String>::new();
    let mut body_fragments = Vec::<String>::new();

    let mut record_change = |kind: DiffChangeKind,
                             section: Option<String>,
                             current_element_id: Option<String>,
                             summary: String,
                             before_text: Option<String>,
                             after_text: Option<String>|
     -> usize {
        let id = changes.len() + 1;
        if let Some(sec) = &section {
            sections_seen.insert(sec.clone());
        }
        changes.push(DiffChange {
            id,
            kind,
            section,
            current_element_id,
            summary,
            before_text,
            after_text,
        });
        id
    };

    let title_change = (from.title.trim() != to.title.trim()).then(|| TextPair {
        before: from.title.trim().to_string(),
        after: to.title.trim().to_string(),
    });
    if let Some(pair) = &title_change {
        let id = record_change(
            DiffChangeKind::Modified,
            None,
            None,
            format!(
                "Title changed from \"{}\" to \"{}\"",
                pair.before, pair.after
            ),
            Some(pair.before.clone()),
            Some(pair.after.clone()),
        );
        body_fragments.push(format!(
            "<div class=\"papyrus-diff-callout papyrus-diff-callout--meta\" data-diff-change=\"{id}\" data-diff-kind=\"modified\"><strong>Title changed:</strong> <del class=\"papyrus-diff-del\">{}</del> <ins class=\"papyrus-diff-ins\">{}</ins></div>",
            html_escape(&pair.before),
            html_escape(&pair.after),
        ));
    }

    let design_changed = from.design != to.design;
    let inline_style_changed = old_doc.inline_styles != new_doc.inline_styles;
    let design_change = design_changed.then(|| TextPair {
        before: from.design.clone(),
        after: to.design.clone(),
    });
    if design_changed || inline_style_changed {
        stats.style_changed = true;
        let summary = if design_changed {
            format!("Style changed: {} → {}", from.design, to.design)
        } else {
            "Document visual styling changed".to_string()
        };
        let id = record_change(
            DiffChangeKind::Style,
            None,
            None,
            summary.clone(),
            design_changed.then(|| from.design.clone()),
            design_changed.then(|| to.design.clone()),
        );
        body_fragments.push(format!(
            "<div class=\"papyrus-diff-callout papyrus-diff-callout--style\" data-diff-change=\"{id}\" data-diff-kind=\"style\"><strong>Style:</strong> {}</div>",
            html_escape(&summary),
        ));
    }

    if old_doc.inline_scripts != new_doc.inline_scripts {
        stats.script_changed = true;
        let summary = "Interactive behavior changed".to_string();
        let id = record_change(
            DiffChangeKind::Script,
            None,
            None,
            summary.clone(),
            None,
            None,
        );
        body_fragments.push(format!(
            "<div class=\"papyrus-diff-callout papyrus-diff-callout--script\" data-diff-change=\"{id}\" data-diff-kind=\"script\"><strong>Interactive behavior:</strong> {}</div>",
            html_escape(&summary),
        ));
    }

    let old_keys: Vec<&str> = old_doc
        .blocks
        .iter()
        .map(|b| b.match_key.as_str())
        .collect();
    let new_keys: Vec<&str> = new_doc
        .blocks
        .iter()
        .map(|b| b.match_key.as_str())
        .collect();
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old_keys,
        &new_keys,
        Some(deadline),
    );

    for op in ops {
        match op.as_tag_tuple() {
            (similar::DiffTag::Equal, _, new_r) => {
                for b in &new_doc.blocks[new_r] {
                    body_fragments.push(render_block_clean(b));
                }
            }
            (similar::DiffTag::Delete, old_r, _) => {
                for b in &old_doc.blocks[old_r] {
                    match &b.kind {
                        BlockKind::Media { alt, .. } => {
                            stats.media_changed = true;
                            let id = record_change(
                                DiffChangeKind::Image,
                                b.section.clone(),
                                None,
                                format!("Image removed ({alt})"),
                                Some(alt.clone()),
                                None,
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--removed\" data-diff-change=\"{id}\" data-diff-kind=\"image\"><span class=\"papyrus-diff-tag\">Removed image</span>{}</div>",
                                render_block_clean(b)
                            ));
                        }
                        BlockKind::Table { rows } => {
                            let summary = format!("Table removed ({} row(s))", rows.len());
                            let id = record_change(
                                DiffChangeKind::Table,
                                b.section.clone(),
                                None,
                                summary,
                                Some(format!("{} row(s)", rows.len())),
                                None,
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--removed\" data-diff-change=\"{id}\" data-diff-kind=\"table\"><span class=\"papyrus-diff-tag\">Removed table</span>{}</div>",
                                render_block_clean(b)
                            ));
                        }
                        _ => {
                            let text = block_text(&b.kind).unwrap_or("").to_string();
                            stats.words_removed += word_tokens(&text).len();
                            let id = record_change(
                                DiffChangeKind::Removed,
                                b.section.clone(),
                                None,
                                format!("Removed: {}", truncate_chars(&text, 80)),
                                Some(text),
                                None,
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--removed\" data-diff-change=\"{id}\" data-diff-kind=\"removed\"><del class=\"papyrus-diff-del\">{}</del></div>",
                                render_block_clean(b)
                            ));
                        }
                    }
                }
            }
            (similar::DiffTag::Insert, _, new_r) => {
                for b in &new_doc.blocks[new_r] {
                    let target_attr = b
                        .element_id
                        .as_deref()
                        .map(|eid| format!(" data-diff-target-id=\"{}\"", html_attr_escape(eid)))
                        .unwrap_or_default();
                    match &b.kind {
                        BlockKind::Media { alt, .. } => {
                            stats.media_changed = true;
                            let id = record_change(
                                DiffChangeKind::Image,
                                b.section.clone(),
                                b.element_id.clone(),
                                format!("Image added ({alt})"),
                                None,
                                Some(alt.clone()),
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--added\" data-diff-change=\"{id}\" data-diff-kind=\"image\"{target_attr}><span class=\"papyrus-diff-tag\">Added image</span>{}</div>",
                                render_block_clean(b)
                            ));
                        }
                        BlockKind::Table { rows } => {
                            let id = record_change(
                                DiffChangeKind::Table,
                                b.section.clone(),
                                b.element_id.clone(),
                                format!("Table added ({} row(s))", rows.len()),
                                None,
                                Some(format!("{} row(s)", rows.len())),
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--added\" data-diff-change=\"{id}\" data-diff-kind=\"table\"{target_attr}><span class=\"papyrus-diff-tag\">Added table</span>{}</div>",
                                render_block_clean(b)
                            ));
                        }
                        _ => {
                            let text = block_text(&b.kind).unwrap_or("").to_string();
                            stats.words_added += word_tokens(&text).len();
                            let id = record_change(
                                DiffChangeKind::Added,
                                b.section.clone(),
                                b.element_id.clone(),
                                format!("Added: {}", truncate_chars(&text, 80)),
                                None,
                                Some(text),
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--added\" data-diff-change=\"{id}\" data-diff-kind=\"added\"{target_attr}><ins class=\"papyrus-diff-ins\">{}</ins></div>",
                                render_block_clean(b)
                            ));
                        }
                    }
                }
            }
            (similar::DiffTag::Replace, old_r, new_r) => {
                let paired = old_r.len().min(new_r.len());
                for idx in 0..paired {
                    let ob = &old_doc.blocks[old_r.start + idx];
                    let nb = &new_doc.blocks[new_r.start + idx];
                    let target_attr = nb
                        .element_id
                        .as_deref()
                        .map(|eid| format!(" data-diff-target-id=\"{}\"", html_attr_escape(eid)))
                        .unwrap_or_default();
                    match (&ob.kind, &nb.kind) {
                        (
                            BlockKind::Media {
                                alt: o_alt,
                                preview_html: o_prev,
                                ..
                            },
                            BlockKind::Media {
                                alt: n_alt,
                                preview_html: n_prev,
                                ..
                            },
                        ) => {
                            stats.media_changed = true;
                            let id = record_change(
                                DiffChangeKind::Image,
                                nb.section.clone().or_else(|| ob.section.clone()),
                                nb.element_id.clone(),
                                format!("Image replaced ({o_alt} → {n_alt})"),
                                Some(o_alt.clone()),
                                Some(n_alt.clone()),
                            );
                            let before_box =
                                o_prev.as_deref().unwrap_or("<span>Previous image</span>");
                            let after_box = n_prev.as_deref().unwrap_or("<span>New image</span>");
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-callout papyrus-diff-callout--media\" data-diff-change=\"{id}\" data-diff-kind=\"image\"{target_attr}><div class=\"papyrus-diff-media-pair\"><div class=\"papyrus-diff-media-before\"><span>Before: {}</span>{before_box}</div><div class=\"papyrus-diff-media-after\"><span>After: {}</span>{after_box}</div></div></div>",
                                html_escape(o_alt),
                                html_escape(n_alt),
                            ));
                        }
                        (BlockKind::Table { rows: orows }, BlockKind::Table { rows: nrows }) => {
                            let id = record_change(
                                DiffChangeKind::Table,
                                nb.section.clone().or_else(|| ob.section.clone()),
                                nb.element_id.clone(),
                                format!(
                                    "Table updated ({} -> {} row(s))",
                                    orows.len(),
                                    nrows.len()
                                ),
                                Some(format!("{} row(s)", orows.len())),
                                Some(format!("{} row(s)", nrows.len())),
                            );
                            body_fragments.push(format!(
                                "<div class=\"papyrus-diff-block papyrus-diff-block--modified\" data-diff-change=\"{id}\" data-diff-kind=\"table\"{target_attr}>{}</div>",
                                render_table_diff(orows, nrows)
                            ));
                        }
                        _ => {
                            let otext = block_text(&ob.kind);
                            let ntext = block_text(&nb.kind);
                            if let (Some(a), Some(b)) = (otext, ntext) {
                                let (added, removed, inline_html) =
                                    word_diff_counts(a, b, deadline);
                                stats.words_added += added;
                                stats.words_removed += removed;
                                let id = record_change(
                                    DiffChangeKind::Modified,
                                    nb.section.clone().or_else(|| ob.section.clone()),
                                    nb.element_id.clone(),
                                    format!("Updated: {}", truncate_chars(b, 80)),
                                    Some(a.to_string()),
                                    Some(b.to_string()),
                                );
                                body_fragments.push(format!(
                                    "<div class=\"papyrus-diff-block papyrus-diff-block--modified\" data-diff-change=\"{id}\" data-diff-kind=\"modified\"{target_attr}><p>{inline_html}</p></div>"
                                ));
                            } else {
                                if matches!(&ob.kind, BlockKind::Media { .. })
                                    || matches!(&nb.kind, BlockKind::Media { .. })
                                {
                                    stats.media_changed = true;
                                }
                                let id = record_change(
                                    DiffChangeKind::Modified,
                                    nb.section.clone().or_else(|| ob.section.clone()),
                                    nb.element_id.clone(),
                                    "Block replaced".into(),
                                    otext.map(str::to_string),
                                    ntext.map(str::to_string),
                                );
                                body_fragments.push(format!(
                                    "<div class=\"papyrus-diff-block papyrus-diff-block--modified\" data-diff-change=\"{id}\" data-diff-kind=\"modified\"{target_attr}><del class=\"papyrus-diff-del\">{}</del><ins class=\"papyrus-diff-ins\">{}</ins></div>",
                                    render_block_clean(ob),
                                    render_block_clean(nb),
                                ));
                            }
                        }
                    }
                }
                for ob in &old_doc.blocks[old_r.start + paired..old_r.end] {
                    let text = block_text(&ob.kind).unwrap_or("Removed block").to_string();
                    stats.words_removed += word_tokens(&text).len();
                    let id = record_change(
                        DiffChangeKind::Removed,
                        ob.section.clone(),
                        None,
                        format!("Removed: {}", truncate_chars(&text, 80)),
                        Some(text),
                        None,
                    );
                    body_fragments.push(format!(
                        "<div class=\"papyrus-diff-block papyrus-diff-block--removed\" data-diff-change=\"{id}\" data-diff-kind=\"removed\"><del class=\"papyrus-diff-del\">{}</del></div>",
                        render_block_clean(ob)
                    ));
                }
                for nb in &new_doc.blocks[new_r.start + paired..new_r.end] {
                    let target_attr = nb
                        .element_id
                        .as_deref()
                        .map(|eid| format!(" data-diff-target-id=\"{}\"", html_attr_escape(eid)))
                        .unwrap_or_default();
                    let text = block_text(&nb.kind).unwrap_or("Added block").to_string();
                    stats.words_added += word_tokens(&text).len();
                    let id = record_change(
                        DiffChangeKind::Added,
                        nb.section.clone(),
                        nb.element_id.clone(),
                        format!("Added: {}", truncate_chars(&text, 80)),
                        None,
                        Some(text),
                    );
                    body_fragments.push(format!(
                        "<div class=\"papyrus-diff-block papyrus-diff-block--added\" data-diff-change=\"{id}\" data-diff-kind=\"added\"{target_attr}><ins class=\"papyrus-diff-ins\">{}</ins></div>",
                        render_block_clean(nb)
                    ));
                }
            }
        }
    }

    stats.total_changes = changes.len();
    stats.sections_changed = sections_seen.len();
    let identical = changes.is_empty();

    let rendered_diff_html = format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{} → {}</title>\n<style>\n{DIFF_STYLES}\n</style>\n</head>\n<body data-papyrus-diff>\n<main class=\"papyrus-diff-doc\">\n{}\n</main>\n</body>\n</html>\n",
        html_escape(&from.label),
        html_escape(&to.label),
        if body_fragments.is_empty() {
            "<p class=\"papyrus-diff-empty\">No visible differences.</p>".to_string()
        } else {
            body_fragments.join("\n")
        }
    );

    StructuredDiff {
        from_label: from.label.clone(),
        to_label: to.label.clone(),
        identical,
        stats,
        title_change,
        design_change,
        changes,
        rendered_diff_html,
    }
}

const DIFF_STYLES: &str = r#"
:root { color-scheme: light dark; }
body[data-papyrus-diff] { margin: 0; padding: 24px clamp(16px, 4vw, 48px) 64px; font: 16px/1.65 -apple-system, BlinkMacSystemFont, "Segoe UI", Inter, sans-serif; color: #1c1917; background: #fafaf9; }
.papyrus-diff-doc { max-width: 50rem; margin: 0 auto; }
.papyrus-diff-ins { background: rgba(34, 197, 94, 0.22); color: #14532d; text-decoration: none; padding: 1px 3px; border-radius: 3px; }
.papyrus-diff-del { background: rgba(239, 68, 68, 0.18); color: #7f1d1d; text-decoration: line-through; padding: 1px 3px; border-radius: 3px; }
.papyrus-diff-block, .papyrus-diff-callout { margin: 12px 0; padding: 10px 14px; border-radius: 8px; border-left: 3px solid #a8a29e; background: rgba(0, 0, 0, 0.025); }
.papyrus-diff-block--added { border-left-color: #16a34a; background: rgba(34, 197, 94, 0.08); }
.papyrus-diff-block--removed { border-left-color: #dc2626; background: rgba(239, 68, 68, 0.08); }
.papyrus-diff-block--modified { border-left-color: #d97706; background: rgba(245, 158, 11, 0.08); }
.papyrus-diff-callout--style, .papyrus-diff-callout--script, .papyrus-diff-callout--meta, .papyrus-diff-callout--media { border-left-color: #2563eb; background: rgba(37, 99, 235, 0.08); }
.papyrus-diff-block[data-diff-active="true"], .papyrus-diff-callout[data-diff-active="true"] { outline: 2px solid #2563eb; outline-offset: 2px; }
.papyrus-diff-tag { display: inline-block; font-size: 12px; font-weight: 600; margin-bottom: 4px; opacity: 0.8; }
.papyrus-diff-media-pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; }
.papyrus-diff-thumb, .papyrus-diff-thumb-svg svg { max-width: 100%; max-height: 160px; border-radius: 6px; display: block; }
.papyrus-diff-table { width: 100%; border-collapse: collapse; margin: 8px 0; }
.papyrus-diff-table td { border: 1px solid rgba(120, 113, 108, 0.3); padding: 6px 8px; }
.papyrus-diff-cell-changed { background: rgba(245, 158, 11, 0.12); }
.papyrus-diff-cell-added { background: rgba(34, 197, 94, 0.12); }
.papyrus-diff-cell-removed { background: rgba(239, 68, 68, 0.12); }
@media (prefers-color-scheme: dark) {
  body[data-papyrus-diff] { color: #f5f5f4; background: #1c1917; }
  .papyrus-diff-ins { background: rgba(34, 197, 94, 0.25); color: #bbf7d0; }
  .papyrus-diff-del { background: rgba(239, 68, 68, 0.25); color: #fecaca; }
  .papyrus-diff-block, .papyrus-diff-callout { background: rgba(255, 255, 255, 0.04); }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    // CONFORMANCE: REQ-PAP-467 / UT-PAP-1248
    // COUNTEREXAMPLE: proof blocks trigger false diffs, raw <script> or CSS code leaks into summaries or rendered_diff_html, or non-text changes are silently omitted.
    #[test]
    fn ut_pap_1248_structured_and_rendered_diff() {
        let proof_a = "<script type=\"application/papyrus-ledger+json\" data-papyrus-proof>{\"index\":0,\"signature\":\"aa\"}</script>";
        let proof_b = "<script type=\"application/papyrus-ledger+json\" data-papyrus-proof>{\"index\":9,\"signature\":\"bb\"}</script>";
        let same_a = DiffInput {
            label: "Version 0".into(),
            title: "Plan".into(),
            design: "editorial".into(),
            body_html: format!("<h1>Overview</h1><p>Hello world.</p>{proof_a}"),
            rendered_body_html: None,
        };
        let same_b = DiffInput {
            label: "Version 1".into(),
            title: "Plan".into(),
            design: "editorial".into(),
            body_html: format!("<h1>Overview</h1><p>Hello world.</p>{proof_b}"),
            rendered_body_html: None,
        };
        let identical = diff_documents(&same_a, &same_b);
        assert!(identical.identical, "{identical:?}");
        assert!(identical.changes.is_empty());

        let old = DiffInput {
            label: "Version 0".into(),
            title: "Draft Budget".into(),
            design: "editorial".into(),
            body_html: format!(
                "<h1>Summary</h1><p>Old paragraph text.</p><table><tr><th>Item</th><th>Cost</th></tr><tr><td>Hosting</td><td>100</td></tr></table><img src=\"data:image/png;base64,AAAA\" alt=\"Old chart\"><script>const secretCode = 42;</script>{proof_a}"
            ),
            rendered_body_html: None,
        };
        let new = DiffInput {
            label: "Working draft".into(),
            title: "Final Budget".into(),
            design: "modern".into(),
            body_html: crate::tools::annotate(
                "<h1>Summary</h1><p>Updated paragraph text.</p><table><tr><th>Item</th><th>Cost</th></tr><tr><td>Hosting</td><td>250</td></tr></table><img src=\"data:image/png;base64,BBBB\" alt=\"New chart\"><p>Extra closing note.</p><script>const secretCode = 99;</script>",
            ),
            rendered_body_html: None,
        };
        let diff = diff_documents(&old, &new);
        assert!(!diff.identical);
        assert!(diff.stats.style_changed);
        assert!(diff.stats.media_changed);
        assert!(diff.stats.script_changed);
        assert!(diff.title_change.is_some());
        assert!(diff.design_change.is_some());
        assert!(diff.changes.iter().any(|c| c.kind == DiffChangeKind::Style));
        assert!(diff.changes.iter().any(
            |c| c.kind == DiffChangeKind::Script && c.summary == "Interactive behavior changed"
        ));
        assert!(diff.changes.iter().any(|c| c.kind == DiffChangeKind::Image));
        assert!(diff.changes.iter().any(|c| c.kind == DiffChangeKind::Table));
        assert!(diff
            .changes
            .iter()
            .any(|c| c.kind == DiffChangeKind::Modified && c.current_element_id.is_some()));
        assert!(diff.changes.iter().any(|c| c.kind == DiffChangeKind::Added));

        // Zero raw <script> tags or raw JS code in rendered_diff_html or model summary.
        assert!(!diff
            .rendered_diff_html
            .to_ascii_lowercase()
            .contains("<script"));
        assert!(!diff.rendered_diff_html.contains("secretCode"));
        let model_text = diff.format_for_model(0, 8192);
        assert!(!model_text.contains("secretCode"));
        for c in &diff.changes {
            assert!(
                diff.rendered_diff_html
                    .contains(&format!("data-diff-change=\"{}\"", c.id)),
                "missing marker for change {}",
                c.id
            );
        }

        // Bounded deadline / paging still succeeds cleanly.
        let paged = diff.format_for_model(0, 80);
        assert!(paged.contains("[continued: pass offset="));

        // CONFORMANCE: REQ-PAP-467 / UT-PAP-1248
        // Hidden panels and state JSON never pollute diffs; rendered_body_html overrides visible blocks while preserving style/script checks; form controls extract entered values.
        let state_old = DiffInput {
            label: "Version 1".into(),
            title: "Connect".into(),
            design: "editorial".into(),
            body_html: "<script type=\"application/json\" data-papyrus-state>{\"lang\":\"de\"}</script><div data-lang-panel=\"de\"><p>Deutsch sichtbar.</p></div><div data-lang-panel=\"ja\" hidden><p>日本語は非表示。</p></div><script>window.toggle=1;</script>".into(),
            rendered_body_html: None,
        };
        let state_new = DiffInput {
            label: "Working draft".into(),
            title: "Connect".into(),
            design: "editorial".into(),
            body_html: "<script type=\"application/json\" data-papyrus-state>{\"lang\":\"ja\"}</script><div data-lang-panel=\"de\"><p>Deutsch sichtbar.</p></div><div data-lang-panel=\"ja\" hidden><p>日本語が表示。</p></div><script>window.toggle=1;</script>".into(),
            rendered_body_html: Some("<div data-lang-panel=\"ja\"><p>日本語が表示。</p><input name=\"note\" value=\"Tokyo office\"><select name=\"tier\"><option value=\"a\">Alpha</option><option value=\"b\" selected>Beta</option></select></div>".into()),
        };
        let active_diff = diff_documents(&state_old, &state_new);
        assert!(
            !active_diff.stats.script_changed,
            "state JSON change must not trigger script_changed"
        );
        assert!(
            !active_diff.rendered_diff_html.contains("日本語は非表示"),
            "hidden element leaked into diff"
        );
        assert!(
            active_diff.rendered_diff_html.contains("日本語が表示"),
            "rendered active view missing from diff"
        );
        assert!(
            active_diff
                .rendered_diff_html
                .contains("note: Tokyo office"),
            "input value missing from diff"
        );
        assert!(
            active_diff.rendered_diff_html.contains("tier: Beta"),
            "selected option missing from diff"
        );
        assert!(
            !active_diff.rendered_diff_html.contains("Alpha"),
            "unselected option leaked into diff"
        );
    }
}
