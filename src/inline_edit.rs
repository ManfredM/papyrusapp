//! Source-preserving, owner-scoped inline passage edits (REQ-PAP-361 / DET-PAP-354).

use std::cell::RefCell;
use std::collections::HashSet;

use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use lol_html::html_content::{ContentType, Element};
use lol_html::{element, rewrite_str, RewriteStrSettings};

const ANCHOR: &str = crate::tools::ANCHOR_ATTR;

#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Replace,
    After,
    Delete,
}

/// Issue #1320: placeholder for protected content inside a passage. The
/// client sends it in place of each island; the server substitutes the
/// island's exact stored bytes.
const KEEP: &str = "papyrus-keep";

/// Issue #1320: any anchored element can be replaced, except active or void
/// ones; `after` and `delete` keep their fixed roots in `apply`.
fn supported(tag: &str) -> bool {
    !active_tag(tag) && !void_tag(tag) && tag != KEEP
}

fn void_tag(tag: &str) -> bool {
    matches!(
        tag,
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

/// DET-PAP-354 `PROTECTED` (#1320), without `input`, which is protected
/// unless it is a checkbox.
const PROTECTED: &str = "script, style, template, noscript, title, xmp, noembed, noframes, plaintext, svg, math, canvas, iframe, object, embed, audio, video, button, textarea, select, form, input";

struct Islands {
    /// The passage source with each outermost island replaced by its placeholder.
    masked: String,
    /// `(tag, exact source bytes)` of each outermost island, in source order.
    bytes: Vec<(String, String)>,
}

/// Find the outermost protected elements of a stored passage.
fn islands(source: &str) -> Result<Islands, String> {
    if source.to_ascii_lowercase().contains(KEEP) {
        return Err("the selected passage already contains reserved editor markup".into());
    }
    let mut nonce = 0;
    let prefix = loop {
        let candidate = format!("<!--papyrus-island-{nonce}-");
        if !source.contains(&candidate) {
            break candidate;
        }
        nonce += 1;
    };
    let tags = RefCell::new(Vec::<String>::new());
    let wrapped = rewrite_str(
        source,
        RewriteStrSettings::new().append_element_content_handler(element!(
            PROTECTED,
            |el: &mut Element| {
                if el.tag_name() == "input"
                    && el
                        .get_attribute("type")
                        .is_some_and(|value| value.eq_ignore_ascii_case("checkbox"))
                {
                    return Ok(());
                }
                let index = tags.borrow().len();
                tags.borrow_mut().push(el.tag_name());
                el.before(&format!("{prefix}{index}-open-->"), ContentType::Html);
                el.after(&format!("{prefix}{index}-close-->"), ContentType::Html);
                Ok(())
            }
        )),
    )
    .map_err(|error| error.to_string())?;
    let tags = tags.into_inner();
    let strip = |text: &str| {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find(&prefix) {
            out.push_str(&rest[..at]);
            let end = rest[at..]
                .find("-->")
                .map_or(rest.len(), |end| at + end + 3);
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    };
    let (mut masked, mut bytes) = (String::new(), Vec::new());
    let (mut at, mut depth, mut open_end, mut open_index) = (0, 0usize, 0, 0);
    while let Some(offset) = wrapped[at..].find(&prefix) {
        let start = at + offset;
        let end = wrapped[start..]
            .find("-->")
            .map(|end| start + end + 3)
            .ok_or("the selected passage cannot be isolated")?;
        let (index, kind) = wrapped[start + prefix.len()..end - 3]
            .split_once('-')
            .ok_or("the selected passage cannot be isolated")?;
        let index: usize = index
            .parse()
            .map_err(|_| "the selected passage cannot be isolated")?;
        if depth == 0 {
            masked.push_str(&wrapped[at..start]);
        }
        match kind {
            "open" => {
                if depth == 0 {
                    (open_end, open_index) = (end, index);
                }
                depth += 1;
            }
            "close" => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("the selected passage cannot be isolated")?;
                if depth == 0 {
                    if index != open_index {
                        return Err("the selected passage cannot be isolated".into());
                    }
                    let tag = &tags[index];
                    masked.push_str(&format!(
                        "<{KEEP} data-index=\"{}\" data-tag=\"{tag}\"></{KEEP}>",
                        bytes.len()
                    ));
                    bytes.push((tag.clone(), strip(&wrapped[open_end..start])));
                }
            }
            _ => return Err("the selected passage cannot be isolated".into()),
        }
        at = end;
    }
    if depth != 0 {
        return Err("the selected passage cannot be isolated".into());
    }
    masked.push_str(&wrapped[at..]);
    Ok(Islands { masked, bytes })
}

/// Substitute each placeholder of a submitted inner fragment with its
/// island's stored bytes. Each island is used at most once. An omitted
/// rendered island was deleted by the author; a non-rendered one (a script,
/// for instance) cannot be, because nobody saw it (REQ-PAP-009).
fn restore(fragment: &str, islands: &[(String, String)]) -> Result<String, String> {
    let refused = || "the inline fragment refers to protected content it does not own".to_string();
    let open = format!("<{KEEP} data-index=\"");
    let close = format!("</{KEEP}>");
    let mut used = HashSet::new();
    let (mut out, mut rest) = (String::new(), fragment);
    while let Some(at) = rest.find(&open) {
        out.push_str(&rest[..at]);
        let after = &rest[at + open.len()..];
        let (index, after) = after.split_once("\" data-tag=\"").ok_or_else(refused)?;
        let (tag, after) = after.split_once("\">").ok_or_else(refused)?;
        let after = after.strip_prefix(close.as_str()).ok_or_else(refused)?;
        let index: usize = index.parse().map_err(|_| refused())?;
        let (expected, bytes) = islands.get(index).ok_or_else(refused)?;
        if expected != tag || !used.insert(index) {
            return Err(refused());
        }
        out.push_str(bytes);
        rest = after;
    }
    out.push_str(rest);
    if out.to_ascii_lowercase().contains(&format!("<{KEEP}")) {
        return Err(refused());
    }
    let unseen = |tag: &str| {
        matches!(
            tag,
            "script"
                | "style"
                | "template"
                | "noscript"
                | "title"
                | "xmp"
                | "noembed"
                | "noframes"
                | "plaintext"
        )
    };
    if islands
        .iter()
        .enumerate()
        .any(|(index, (tag, _))| unseen(tag) && !used.contains(&index))
    {
        return Err("inline edits cannot remove content that is not shown".into());
    }
    Ok(out)
}

fn active_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "iframe"
            | "object"
            | "embed"
            | "base"
            | "link"
            | "meta"
            | "html"
            | "head"
            | "body"
            | "foreignobject"
            // These containers change HTML5 tokenizer/tree-builder modes.
            // Refuse them rather than validating an inert-looking attribute
            // that a scripting-enabled browser can reinterpret as active HTML.
            | "noscript"
            | "template"
            | "svg"
            | "math"
            | "xmp"
            | "noembed"
            | "noframes"
            | "plaintext"
            | "textarea"
            | "title"
            | "button"
            | "select"
            | "audio"
            | "video"
            | "canvas"
            | "form"
            | "tool_call"
    ) || tag.starts_with("function=")
        || tag.starts_with("parameter=")
}

pub(crate) fn block_structure(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "caption"
            | "center"
            | "col"
            | "colgroup"
            | "dd"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "legend"
            | "li"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn owned_attribute(name: &str) -> bool {
    name == "data-pid"
        || name == "data-helper-occupancy"
        || name == "data-inline-command"
        || name.starts_with("data-papyrus-inline")
        || name.starts_with("data-pap-inline")
        || name.starts_with("data-papyrus-editor")
        || name.starts_with("data-inline-editor")
        || name.starts_with("data-papyrus-helper")
        || name.starts_with("data-papyrus-state")
        || name.starts_with("data-papyrus-provenance")
        || name.starts_with("data-papyrus-proof")
}

fn active_attribute(name: &str, value: &str) -> bool {
    if name.starts_with("on") || matches!(name, "srcdoc" | "formaction") {
        return true;
    }
    if matches!(name, "href" | "src" | "xlink:href" | "action") {
        let value = value
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
            .collect::<String>()
            .to_ascii_lowercase();
        return value.starts_with("javascript:")
            || value.starts_with("vbscript:")
            || value.starts_with("data:text/html");
    }
    false
}

#[derive(Default)]
struct Fragment {
    root: String,
    stack: Vec<String>,
    roots: usize,
    invalid: bool,
    active: HashSet<(String, String)>,
}

/// Tokenize without browser DOM normalization: table fragments remain table
/// fragments, and incomplete markup cannot escape the selected passage.
fn inspect(html: &str, submitted: bool) -> Result<Fragment, String> {
    struct Check {
        state: RefCell<Fragment>,
        submitted: bool,
    }
    impl TokenSink for Check {
        type Handle = ();
        fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
            let mut state = self.state.borrow_mut();
            match token {
                Token::TagToken(tag) => {
                    let name = tag.name.to_string();
                    if active_tag(&name) {
                        state.invalid = true;
                    }
                    if tag.kind == TagKind::StartTag {
                        if state.stack.is_empty() {
                            state.roots += 1;
                            state.root = name.clone();
                        }
                        if state.stack.iter().any(|parent| {
                            matches!(
                                parent.as_str(),
                                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                            )
                        }) && block_structure(&name)
                        {
                            state.invalid = true;
                        }
                        if state.stack.last().is_some_and(|parent| parent == "tr")
                            && !matches!(name.as_str(), "td" | "th")
                        {
                            state.invalid = true;
                        }
                        if !state.stack.is_empty()
                            && match name.as_str() {
                                "li" => !state
                                    .stack
                                    .last()
                                    .is_some_and(|parent| matches!(parent.as_str(), "ul" | "ol")),
                                "td" | "th" => {
                                    !state.stack.last().is_some_and(|parent| parent == "tr")
                                }
                                "tr" => !state.stack.last().is_some_and(|parent| {
                                    matches!(parent.as_str(), "table" | "tbody" | "thead" | "tfoot")
                                }),
                                _ => false,
                            }
                        {
                            state.invalid = true;
                        }
                        for attr in &tag.attrs {
                            let attr_name = attr.name.local.to_string();
                            let value = attr.value.to_string();
                            if self.submitted && owned_attribute(&attr_name) {
                                state.invalid = true;
                            }
                            if active_attribute(&attr_name, &value) {
                                state.active.insert((attr_name, value));
                            }
                        }
                        if name == "input"
                            && !tag.attrs.iter().any(|a| {
                                &*a.name.local == "type" && a.value.eq_ignore_ascii_case("checkbox")
                            })
                        {
                            state.invalid = true;
                        }
                        if !void_tag(&name) {
                            if tag.self_closing {
                                state.invalid = true;
                            }
                            state.stack.push(name);
                        }
                    } else if state.stack.pop().as_deref() != Some(&name) {
                        state.invalid = true;
                    }
                }
                Token::CharacterTokens(text)
                    if state.stack.is_empty() && !text.trim().is_empty() =>
                {
                    state.invalid = true
                }
                Token::DoctypeToken(_) | Token::ParseError(_) | Token::NullCharacterToken => {
                    state.invalid = true
                }
                _ => {}
            }
            TokenSinkResult::Continue
        }
    }
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let tokenizer = Tokenizer::new(
        Check {
            state: RefCell::new(Fragment::default()),
            submitted,
        },
        Default::default(),
    );
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    let state = tokenizer.sink.state.into_inner();
    if state.invalid || state.roots != 1 || !state.stack.is_empty() || !supported(&state.root) {
        return Err("the inline fragment must be one complete supported passage without runtime or editor markup".into());
    }
    Ok(state)
}

fn markers(source: &str) -> (String, String) {
    let mut n = 0;
    loop {
        let start = format!("<!--papyrus-inline-capture-{n}-start-->");
        let end = format!("<!--papyrus-inline-capture-{n}-end-->");
        if !source.contains(&start) && !source.contains(&end) {
            return (start, end);
        }
        n += 1;
    }
}

fn captured(wrapped: &str, start: &str, end: &str) -> Result<String, String> {
    let begin = wrapped
        .find(start)
        .ok_or("the selected passage cannot be isolated")?
        + start.len();
    let finish = wrapped[begin..]
        .find(end)
        .ok_or("the selected passage has no closing tag")?
        + begin;
    Ok(wrapped[begin..finish].to_string())
}

#[derive(Default)]
struct Target {
    count: usize,
    list: bool,
    cell: bool,
    body_row: bool,
    caption: bool,
    invalid_parent: bool,
}

/// Resolve with fixed selectors and opaque exact comparison, never by turning
/// caller input into selector syntax or a transient `data-pid` capability.
fn target(body: &str, anchor: &str) -> Result<(String, Target), String> {
    let (start, end) = markers(body);
    let found = RefCell::new(Target::default());
    let same = |el: &Element| el.get_attribute(ANCHOR).as_deref() == Some(anchor);
    let wrapped = rewrite_str(body, RewriteStrSettings::new()
        .append_element_content_handler(element!("[data-papyrus-anchor]", |el: &mut Element| {
            if same(el) { found.borrow_mut().count += 1; el.before(&start, ContentType::Html); el.after(&end, ContentType::Html); }
            Ok(())
        }))
        .append_element_content_handler(element!("ul > li, ol > li", |el: &mut Element| { if same(el) { found.borrow_mut().list = true; } Ok(()) }))
        .append_element_content_handler(element!("tr > td, tr > th", |el: &mut Element| { if same(el) { found.borrow_mut().cell = true; } Ok(()) }))
        .append_element_content_handler(element!("tbody > tr", |el: &mut Element| { if same(el) { found.borrow_mut().body_row = true; } Ok(()) }))
        .append_element_content_handler(element!("figure > figcaption", |el: &mut Element| { if same(el) { found.borrow_mut().caption = true; } Ok(()) }))
        .append_element_content_handler(element!("table > *, thead > *, tbody > *, tfoot > *, tr > *, ul > *, ol > *, p > *, h1 > *, h2 > *, h3 > *, h4 > *, h5 > *, h6 > *", |el: &mut Element| { if same(el) && matches!(el.tag_name().as_str(), "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6") { found.borrow_mut().invalid_parent = true; } Ok(()) })))
        .map_err(|error| error.to_string())?;
    let found = found.into_inner();
    if found.count != 1 {
        return Err("the inline target must identify exactly one existing durable passage".into());
    }
    Ok((captured(&wrapped, &start, &end)?, found))
}

pub(crate) fn inner(fragment: &str) -> Result<String, String> {
    let (start, end) = markers(fragment);
    let first = RefCell::new(true);
    let wrapped = rewrite_str(
        fragment,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "*",
            |el: &mut Element| {
                if *first.borrow() {
                    *first.borrow_mut() = false;
                    el.prepend(&start, ContentType::Html);
                    el.append(&end, ContentType::Html);
                }
                Ok(())
            }
        )),
    )
    .map_err(|error| error.to_string())?;
    captured(&wrapped, &start, &end)
}

/// DET-PAP-355: share the same source/fragment eligibility with scoped turns.
pub(crate) fn passage(body: &str, anchor: &str) -> Result<String, String> {
    let (source, _) = target(body, anchor)?;
    apply(body, anchor, Operation::Replace, Some(&source))?;
    Ok(source)
}

pub fn apply(
    body: &str,
    anchor: &str,
    operation: Operation,
    html: Option<&str>,
) -> Result<String, String> {
    if !crate::tools::valid_anchor(anchor) {
        return Err("inline edits require a valid durable passage anchor".into());
    }
    match (operation, html) {
        (Operation::Delete, None) => {}
        (Operation::Replace | Operation::After, Some(value)) if !value.trim().is_empty() => {}
        _ => return Err("replace/after require html; delete must omit html".into()),
    }
    let (source, context) = target(body, anchor)?;
    let islands = islands(&source)?;
    let original = inspect(&islands.masked, false)?;
    if context.invalid_parent
        || match original.root.as_str() {
            "li" => !context.list,
            "td" | "th" => !context.cell,
            "tr" => !context.body_row,
            "figcaption" => !context.caption,
            _ => false,
        }
    {
        return Err("the selected passage has an unsupported structural parent".into());
    }
    let fragment = match html {
        Some(html) => {
            if operation != Operation::Replace && html.to_ascii_lowercase().contains(KEEP) {
                return Err("the adjacent fragment is not valid for this passage".into());
            }
            let submitted = inspect(html, true)?;
            if !submitted.active.is_subset(&original.active) {
                return Err("inline edits cannot introduce active handlers or URLs".into());
            }
            match operation {
                Operation::Replace if submitted.root != original.root => {
                    return Err("replacement must retain the selected passage tag".into())
                }
                Operation::After
                    if !match original.root.as_str() {
                        "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => submitted.root == "p",
                        "li" => submitted.root == "li" && context.list,
                        "tr" => submitted.root == "tr" && context.body_row,
                        _ => false,
                    } =>
                {
                    return Err("the adjacent fragment is not valid for this passage".into())
                }
                _ => {}
            }
            if operation == Operation::Replace {
                restore(&inner(html)?, &islands.bytes)?
            } else {
                crate::tools::strip_anchors(html)
            }
        }
        None => {
            if !matches!(original.root.as_str(), "p" | "li" | "tr") {
                return Err(
                    "only paragraphs, list items and table body rows can be deleted inline".into(),
                );
            }
            String::new()
        }
    };
    rewrite_str(
        body,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-papyrus-anchor]",
            |el: &mut Element| {
                if el.get_attribute(ANCHOR).as_deref() == Some(anchor) {
                    match operation {
                        Operation::Replace => el.set_inner_content(&fragment, ContentType::Html),
                        Operation::After => el.after(&fragment, ContentType::Html),
                        Operation::Delete => el.remove(),
                    }
                }
                Ok(())
            }
        )),
    )
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "aaaaaaaaaaaaaaaa";

    #[test]
    fn ut_pap_662_source_patch_is_scoped_and_preserves_authored_attributes() {
        // CONFORMANCE: REQ-PAP-361 / UT-PAP-662
        // COUNTEREXAMPLE: changing one passage normalizes an unrelated script,
        // replaces root attributes/identity, persists editor chrome, admits an
        // ambiguous target or inserts invalid table/list structure.
        let prefix = "<style>p { color: red; }</style><script>const x = '  <p>  ';\n</script>\n";
        let root = format!("<p class='author' style='color: blue' contenteditable='false' spellcheck='false' data-custom='X' onclick='author()' data-papyrus-anchor='{A}'>");
        let suffix = "\n<aside data-custom='untouched'>keep &amp; this</aside>";
        let body = format!("{prefix}{root}Old <b>text</b></p>{suffix}");
        let fragment = "<p class='different'>New <strong title='own'>text</strong><img src='data:image/png;base64,AA==' alt='own'></p>";
        assert_eq!(apply(&body, A, Operation::Replace, Some(fragment)).unwrap(), format!("{prefix}{root}New <strong title='own'>text</strong><img src='data:image/png;base64,AA==' alt='own'></p>{suffix}"));
        assert_eq!(
            apply(&body, A, Operation::Delete, None).unwrap(),
            format!("{prefix}{suffix}")
        );
        let after = apply(
            &body,
            A,
            Operation::After,
            Some("<p data-papyrus-anchor='bbbbbbbbbbbbbbbb' class='new'>Next</p>"),
        )
        .unwrap();
        assert_eq!(
            after,
            format!("{prefix}{root}Old <b>text</b></p><p class='new'>Next</p>{suffix}")
        );
        for tag in ["h1", "h2", "h3", "h4", "h5", "h6", "p"] {
            let source = format!("<{tag} data-papyrus-anchor='{A}' data-own='yes'>Old</{tag}>");
            assert_eq!(
                apply(
                    &source,
                    A,
                    Operation::Replace,
                    Some(&format!("<{tag}>New <s>text</s></{tag}>"))
                )
                .unwrap(),
                source.replace("Old", "New <s>text</s>")
            );
        }
        for (before, fragment) in [
            (format!("<ul><li data-papyrus-anchor='{A}'>Item</li></ul>"), "<li>Next</li>"),
            (format!("<ol><li data-papyrus-anchor='{A}'><label><input type='checkbox' checked> Own</label></li></ol>"), "<li><label><input type='checkbox'> Next</label></li>"),
            (format!("<table><tbody><tr data-papyrus-anchor='{A}'><td>One</td></tr></tbody></table>"), "<tr><td class='number'>Two</td></tr>"),
        ] {
            let inserted = apply(&before, A, Operation::After, Some(fragment)).unwrap();
            assert!(inserted.contains(fragment));
            let deleted = apply(&before, A, Operation::Delete, None).unwrap();
            assert!(!deleted.contains(A));
        }
        for (before, fragment) in [
            (
                format!("<figure><figcaption data-papyrus-anchor='{A}'>Old</figcaption></figure>"),
                "<figcaption>New</figcaption>",
            ),
            (
                format!(
                    "<table><tbody><tr><td data-papyrus-anchor='{A}'>Old</td></tr></tbody></table>"
                ),
                "<td>New</td>",
            ),
            (
                format!(
                    "<table><thead><tr><th data-papyrus-anchor='{A}'>Old</th></tr></thead></table>"
                ),
                "<th>New</th>",
            ),
        ] {
            assert_eq!(
                apply(&before, A, Operation::Replace, Some(fragment)).unwrap(),
                before.replace("Old", "New")
            );
        }
        for bad in [
            "<p><script>bad()</script></p>",
            "<p><style>p{}</style></p>",
            "<p><iframe></iframe></p>",
            "<p data-pid='p1'>Bad</p>",
            "<p data-papyrus-inline-editor>Bad</p>",
            "<p onclick='new()'>Bad</p>",
            "<p><a href='javascript:bad()'>Bad</a></p>",
            "<p>Open",
            "<p>One</p><p>Two</p>",
            "<h1>Wrong tag</h1>",
        ] {
            assert!(
                apply(&body, A, Operation::Replace, Some(bad)).is_err(),
                "{bad}"
            );
        }
        assert!(apply(&body, "p1", Operation::Delete, None).is_err());
        assert!(apply(&body, "bbbbbbbbbbbbbbbb", Operation::Delete, None).is_err());
        assert!(apply(&format!("{body}{body}"), A, Operation::Delete, None).is_err());
        assert!(apply(&body, A, Operation::Delete, Some("<p>Bad</p>")).is_err());
        assert!(apply(&body, A, Operation::Replace, None).is_err());
        assert!(apply(&body, A, Operation::After, Some(" ")).is_err());
        assert!(apply(&body, A, Operation::After, Some("<li>Wrong parent</li>")).is_err());
        assert!(apply(
            &format!("<li data-papyrus-anchor='{A}'>Orphan</li>"),
            A,
            Operation::Delete,
            None
        )
        .is_err());
        assert!(apply(
            &format!(
                "<table><thead><tr data-papyrus-anchor='{A}'><th>Header</th></tr></thead></table>"
            ),
            A,
            Operation::Delete,
            None
        )
        .is_err());
        assert!(apply(
            &format!("<p data-papyrus-anchor='{A}'><script>author()</script>Text</p>"),
            A,
            Operation::Replace,
            Some("<p>New</p>")
        )
        .is_err());
        let with_handler = format!("<p data-papyrus-anchor='{A}'><a href='https://example.test' onclick='author()'>Old</a></p>");
        assert!(apply(
            &with_handler,
            A,
            Operation::Replace,
            Some("<p><a href='https://example.test' onclick='author()'>New</a></p>")
        )
        .unwrap()
        .contains("onclick='author()'"));
        // Ordinary and custom inert inline markup belongs to the author; a
        // text correction must not require flattening it to a small tag set.
        for markup in [
            "<q cite='https://example.test'>Old</q>",
            "<cite>Old</cite>",
            "<dfn>Old</dfn>",
            "<samp>Old</samp>",
            "<var>Old</var>",
            "<bdi>Old</bdi>",
            "<bdo dir='rtl'>Old</bdo>",
            "<ruby>Old<rp>(</rp><rt>reading</rt><rp>)</rp></ruby>",
            "<author-note data-custom='retained' class='own'>Old</author-note>",
        ] {
            for tag in ["p", "h1", "h2", "h3", "h4", "h5", "h6"] {
                let source =
                    format!("<{tag} data-papyrus-anchor='{A}' data-own='root'>{markup}</{tag}>");
                let corrected = source.replace("Old", "Corrected");
                assert_eq!(
                    apply(&source, A, Operation::Replace, Some(&corrected)).unwrap(),
                    corrected,
                    "{tag}: {markup}"
                );
            }
        }
        for markup in [
            "<p><div>Escaping block</div></p>",
            "<p><hr></p>",
            "<p><h2>Nested heading</h2></p>",
            "<p><button>Control</button></p>",
        ] {
            let source = format!("<p data-papyrus-anchor='{A}'>Safe</p>");
            assert!(apply(&source, A, Operation::Replace, Some(markup)).is_err());
        }
        // HTML5 raw-text parsing must not reveal an active handler that the
        // validation tokenizer interpreted as an inert attribute value.
        let list = format!("<ul><li data-papyrus-anchor='{A}'>Safe</li></ul>");
        let parser_bypass = r#"<li><noscript><p title="</noscript><img src=data:,x onerror=window.inlineGuardProbe=1>">Text</p></noscript></li>"#;
        assert!(
            apply(&list, A, Operation::Replace, Some(parser_bypass)).is_err(),
            "raw-text parser confusion must refuse a newly active event handler"
        );
        for tag in [
            "noscript",
            "template",
            "svg",
            "math",
            "xmp",
            "noembed",
            "noframes",
            "plaintext",
            "textarea",
            "title",
        ] {
            let fragment = format!("<li><{tag}>Text</{tag}></li>");
            for operation in [Operation::Replace, Operation::After] {
                assert!(
                    apply(&list, A, operation, Some(&fragment)).is_err(),
                    "{tag} must not change the browser's fragment parsing mode"
                );
            }
        }
    }

    #[test]
    fn ut_pap_806_generic_passages_and_protected_islands() {
        // CONFORMANCE: REQ-PAP-361 / UT-PAP-806
        // COUNTEREXAMPLE: a div replacement is refused as unsupported (the
        // address-block defect of #1320), an island's bytes or handler are
        // rewritten or lost, or one island's bytes are substituted for another's.
        let outside = "<p data-papyrus-anchor='bbbbbbbbbbbbbbbb'>Outside</p>";
        for tag in ["div", "dd", "summary", "blockquote", "pre", "address"] {
            let body = format!(
                "{outside}<{tag} class='kept' data-papyrus-anchor='{A}'>Old<br>line</{tag}>"
            );
            assert_eq!(
                apply(
                    &body,
                    A,
                    Operation::Replace,
                    Some(&format!("<{tag}>New<br>line</{tag}>"))
                )
                .unwrap(),
                format!(
                    "{outside}<{tag} class='kept' data-papyrus-anchor='{A}'>New<br>line</{tag}>"
                ),
                "{tag}"
            );
        }
        let caption = format!("<table><caption data-papyrus-anchor='{A}'>Old</caption><tbody><tr><td>x</td></tr></tbody></table>");
        assert_eq!(
            apply(
                &caption,
                A,
                Operation::Replace,
                Some("<caption>New</caption>")
            )
            .unwrap(),
            caption.replace(">Old<", ">New<")
        );

        let svg = "<svg viewBox='0 0 10 10'><title>Icon</title><path d='M0 0'/></svg>";
        let button =
            "<button onclick=\"go('x')\" data-papyrus-anchor='cccccccccccccccc'>Go</button>";
        let body = format!("<div data-papyrus-anchor='{A}'>{svg} Old text {button}<input type=\"checkbox\" checked></div>");
        let keep = |index: usize, tag: &str| {
            format!("<papyrus-keep data-index=\"{index}\" data-tag=\"{tag}\"></papyrus-keep>")
        };
        let replaced = apply(
            &body,
            A,
            Operation::Replace,
            Some(&format!(
                "<div>{} New text {}<input type=\"checkbox\" checked=\"\"></div>",
                keep(0, "svg"),
                keep(1, "button")
            )),
        )
        .unwrap();
        assert_eq!(replaced, format!("<div data-papyrus-anchor='{A}'>{svg} New text {button}<input type=\"checkbox\" checked=\"\"></div>"));
        let reordered = apply(
            &body,
            A,
            Operation::Replace,
            Some(&format!(
                "<div>{}Only{}</div>",
                keep(1, "button"),
                keep(0, "svg")
            )),
        )
        .unwrap();
        assert_eq!(
            reordered,
            format!("<div data-papyrus-anchor='{A}'>{button}Only{svg}</div>")
        );
        assert_eq!(
            apply(
                &body,
                A,
                Operation::Replace,
                Some(&format!(
                    "<div>Without the icon {}</div>",
                    keep(1, "button")
                ))
            )
            .unwrap(),
            format!("<div data-papyrus-anchor='{A}'>Without the icon {button}</div>")
        );
        for refused in [
            format!("<div>{}</div>", keep(1, "svg")),
            format!("<div>{}</div>", keep(2, "svg")),
            format!("<div>{}{}</div>", keep(0, "svg"), keep(0, "svg")),
            "<div><papyrus-keep data-index=\"0\" data-tag=\"svg\">x</papyrus-keep></div>"
                .to_string(),
            "<div><papyrus-keep data-tag=\"svg\" data-index=\"0\"></papyrus-keep></div>"
                .to_string(),
            format!("<div>{svg} New</div>"),
            "<div><button onclick=\"go('x')\">Go</button></div>".to_string(),
        ] {
            assert!(
                apply(&body, A, Operation::Replace, Some(&refused)).is_err(),
                "{refused}"
            );
        }
        let scripted =
            format!("<div data-papyrus-anchor='{A}'><script>author()</script>{svg}Old</div>");
        assert!(apply(
            &scripted,
            A,
            Operation::Replace,
            Some(&format!("<div>{}New</div>", keep(1, "svg")))
        )
        .is_err());
        assert_eq!(
            apply(
                &scripted,
                A,
                Operation::Replace,
                Some(&format!("<div>{}New</div>", keep(0, "script")))
            )
            .unwrap(),
            format!("<div data-papyrus-anchor='{A}'><script>author()</script>New</div>")
        );
        let reserved = format!("<div data-papyrus-anchor='{A}'>{}</div>", keep(0, "svg"));
        assert!(apply(&reserved, A, Operation::Replace, Some("<div>New</div>")).is_err());
        let div = format!("<div data-papyrus-anchor='{A}'>Old</div>");
        assert!(apply(&div, A, Operation::After, Some("<div>Next</div>")).is_err());
        assert!(apply(&div, A, Operation::Delete, None).is_err());
        let paragraph = format!("<p data-papyrus-anchor='{A}'>{svg}Old</p>");
        assert!(apply(
            &paragraph,
            A,
            Operation::After,
            Some(&format!("<p>{}</p>", keep(0, "svg")))
        )
        .is_err());
    }
}
