//! Platform-neutral email HTML compiler and RFC 5322 / MIME `.eml` assembler
//! (REQ-PAP-473, SYS-PAP-270, DET-PAP-497).
//!
//! Compiles a Papyrus document body plus its resolved design CSS (and any
//! in-body `<style>` blocks) into email-safe inline-CSS HTML and a clean
//! plain-text fallback. Produces either:
//! - Clipboard-ready HTML + plain text (`extract_cid_images = false`), or
//! - RFC 5322 + MIME `.eml` bytes with `cid:` inline images and both
//!   `X-Unsent: 1` (Outlook / Thunderbird) and
//!   `X-Uniform-Type-Identifier: com.apple.mail-draft` (Apple Mail).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use html5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{parse_document, Attribute, QualName};
use time::format_description::well_known::Rfc2822;
use time::OffsetDateTime;

/// Maximum recursion depth when resolving nested `var(--name, fallback)`.
const MAX_VAR_DEPTH: usize = 16;

/// Base64 MIME line wrap width per RFC 2045 §6.8.
const MIME_WRAP: usize = 76;

/// Target email viewport dimensions used to evaluate `@media` width queries,
/// `vw`/`vh`, and `clamp()`/`min()`/`max()` length expressions consistently
/// across desktop and webmail clients (DET-PAP-497).
const EMAIL_VIEWPORT_WIDTH_PX: f64 = 680.0;
const EMAIL_VIEWPORT_HEIGHT_PX: f64 = 800.0;
const ROOT_FONT_PX: f64 = 16.0;

/// An extracted inline raster image referenced by `cid:<cid>` inside `.eml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub cid: String,
    pub mime_type: String,
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// An optional file attachment included inside a `multipart/mixed` `.eml` message.
#[derive(Debug, Clone, Copy)]
pub struct EmailAttachment<'a> {
    pub filename: &'a str,
    pub mime_type: &'a str,
    pub bytes: &'a [u8],
}

/// Output of compiling a document for email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledEmail {
    pub subject: String,
    pub html: String,
    pub text: String,
    pub inline_images: Vec<InlineImage>,
    pub warnings: Vec<String>,
}

/// Compile a document title, body HTML, and effective design CSS for email.
///
/// When `extract_cid_images` is `true`, safe embedded raster `data:image/...`
/// URLs are decoded into `inline_images` and rewritten to `cid:` references
/// (for `.eml` drafts). When `false`, `data:` URLs stay in place and
/// `"inline_images_clipboard"` is added to `warnings` if any are present.
pub fn compile_for_email(
    title: &str,
    body_html: &str,
    design_css: &str,
    extract_cid_images: bool,
) -> CompiledEmail {
    let subject = sanitize_subject(title);
    let wrapped = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body data-papyrus-body>{body_html}</body></html>"
    );
    let doc = parse_document(
        Sink {
            document: Node::new(None, Vec::new(), false),
        },
        Default::default(),
    )
    .one(wrapped);

    let mut warnings: Vec<String> = Vec::new();
    let mut push_warning = |code: &str| {
        if !warnings.iter().any(|w| w == code) {
            warnings.push(code.to_string());
        }
    };

    // Collect body `<style>` text before stripping active/style nodes so
    // self-styled documents keep precedence over the base design CSS
    // (layer_rank 1 vs layer_rank 0, matching the editor cascade).
    let mut body_css = String::new();
    collect_style_text(&doc, &mut body_css);
    let is_self_styled_doc = !body_css.trim().is_empty();

    let stylesheet = parse_stylesheet(design_css, &body_css);

    // Resolve body-level styles and inherited custom properties for the outer container wrapper.
    let body_node = find_element(&doc, "body").unwrap_or_else(|| doc.clone());
    let (body_styles, body_vars) =
        compute_element_styles(&body_node, &stylesheet, &stylesheet.vars);

    // Sanitize tree, convert checkboxes & SVGs, inline styles, extract CID images.
    let mut inline_images: Vec<InlineImage> = Vec::new();
    let mut image_counter: usize = 0;
    let mut saw_clipboard_image = false;

    // Inline styles onto descendants BEFORE dropping `<style>` / transforming
    // checkboxes so selector matching sees the original DOM structure.
    inline_styles_recursive(&body_node, &stylesheet, &body_vars);

    let mut ctx = TransformCtx {
        extract_cid_images,
        inline_images: &mut inline_images,
        image_counter: &mut image_counter,
        saw_script: false,
        saw_svg: false,
        saw_clipboard_image: &mut saw_clipboard_image,
    };
    transform_children(&body_node, &mut ctx);

    if ctx.saw_script {
        push_warning("scripts_omitted");
    }
    if ctx.saw_svg {
        push_warning("svg_simplified");
    }
    if saw_clipboard_image {
        push_warning("inline_images_clipboard");
    }

    // Build outer container style from resolved body declarations with full-width
    // framing and minimal horizontal margins so mail clients do not pinch the email
    // into a narrow 680px strip (DET-PAP-497). `@media` / `vw` / `clamp()` still
    // evaluate against `EMAIL_VIEWPORT_WIDTH_PX` so desktop grids collapse cleanly.
    let mut container_decls = body_styles;
    container_decls.retain(|(k, _)| {
        !matches!(
            k.as_str(),
            "min-height"
                | "height"
                | "max-width"
                | "margin"
                | "margin-left"
                | "margin-right"
                | "padding"
                | "padding-top"
                | "padding-right"
                | "padding-bottom"
                | "padding-left"
        )
    });
    set_decl(&mut container_decls, "width", "100%");
    set_decl(&mut container_decls, "margin", "0");
    set_decl(
        &mut container_decls,
        "padding",
        if is_self_styled_doc {
            "8px 12px"
        } else {
            "20px"
        },
    );
    set_decl(&mut container_decls, "box-sizing", "border-box");
    let container_style = serialize_decls(&container_decls);

    let mut inner_html = String::new();
    for child in body_node.children.borrow().iter() {
        serialize_html(child, &mut inner_html);
    }

    let html = format!(
        "<div style=\"{}\">{}</div>",
        escape_attr(&container_style),
        inner_html
    );

    let mut text = String::new();
    render_plain_text(&body_node, &mut text, &mut TextState::default());
    let text = normalize_plain_text(&text);

    CompiledEmail {
        subject,
        html,
        text,
        inline_images,
        warnings,
    }
}

/// Assemble a platform-neutral RFC 5322 + MIME `.eml` message from a compiled email.
///
/// Emits both `X-Unsent: 1` (Outlook / Thunderbird) and
/// `X-Uniform-Type-Identifier: com.apple.mail-draft` (Apple Mail) so each
/// desktop mail client recognizes the file as an editable draft.
pub fn assemble_eml(compiled: &CompiledEmail) -> String {
    assemble_eml_with_attachment(compiled, None)
}

/// Assemble a platform-neutral RFC 5322 + MIME `.eml` message from a compiled email
/// and an optional downloadable file attachment (wrapped in `multipart/mixed`).
pub fn assemble_eml_with_attachment(
    compiled: &CompiledEmail,
    attachment: Option<EmailAttachment<'_>>,
) -> String {
    let mut rand_bytes = [0u8; 24];
    let _ = getrandom::fill(&mut rand_bytes);
    let rand_hex = crate::store::hex(&rand_bytes);
    let msg_id = &rand_hex[..32];
    let alt_boundary = format!("=_papyrus_alt_{}", &rand_hex[..16]);
    let rel_boundary = format!("=_papyrus_rel_{}", &rand_hex[16..32]);
    let mix_boundary = format!("=_papyrus_mix_{}", &rand_hex[32..48]);
    let date = OffsetDateTime::now_utc()
        .format(&Rfc2822)
        .unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 +0000".to_string());

    let subject_header = encode_rfc2047_if_needed(&sanitize_subject(&compiled.subject));

    let mut out = String::new();
    push_crlf(&mut out, "MIME-Version: 1.0");
    push_crlf(&mut out, &format!("Date: {date}"));
    push_crlf(&mut out, &format!("Message-ID: <{msg_id}@papyrus.local>"));
    push_crlf(&mut out, &format!("Subject: {subject_header}"));
    push_crlf(&mut out, "X-Unsent: 1");
    push_crlf(&mut out, "X-Uniform-Type-Identifier: com.apple.mail-draft");
    push_crlf(&mut out, "X-Mailer: Papyrus");

    let html_doc = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"color-scheme\" content=\"light\"><meta name=\"supported-color-schemes\" content=\"light\"></head><body style=\"margin:0;padding:0;color-scheme:light\">{body}</body></html>",
        body = compiled.html
    );

    if let Some(att) = attachment {
        let safe_name = sanitize_attachment_filename(att.filename);
        push_crlf(
            &mut out,
            &format!("Content-Type: multipart/mixed; boundary=\"{mix_boundary}\""),
        );
        push_crlf(&mut out, "");
        push_crlf(&mut out, &format!("--{mix_boundary}"));
        write_body_mime_parts(&mut out, compiled, &html_doc, &alt_boundary, &rel_boundary);

        push_crlf(&mut out, &format!("--{mix_boundary}"));
        push_crlf(
            &mut out,
            &format!("Content-Type: {}; name=\"{safe_name}\"", att.mime_type),
        );
        push_crlf(&mut out, "Content-Transfer-Encoding: base64");
        push_crlf(
            &mut out,
            &format!("Content-Disposition: attachment; filename=\"{safe_name}\""),
        );
        push_crlf(&mut out, "");
        write_base64_wrapped(&mut out, att.bytes);
        push_crlf(&mut out, &format!("--{mix_boundary}--"));
    } else {
        write_body_mime_parts(&mut out, compiled, &html_doc, &alt_boundary, &rel_boundary);
    }

    out
}

fn sanitize_attachment_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | '\r' | '\n'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "document.html".to_string()
    } else {
        trimmed.to_string()
    }
}

fn write_body_mime_parts(
    out: &mut String,
    compiled: &CompiledEmail,
    html_doc: &str,
    alt_boundary: &str,
    rel_boundary: &str,
) {
    if compiled.inline_images.is_empty() {
        push_crlf(
            out,
            &format!("Content-Type: multipart/alternative; boundary=\"{alt_boundary}\""),
        );
        push_crlf(out, "");
        write_alternative_parts(out, alt_boundary, &compiled.text, html_doc);
    } else {
        push_crlf(
            out,
            &format!(
                "Content-Type: multipart/related; type=\"multipart/alternative\"; boundary=\"{rel_boundary}\""
            ),
        );
        push_crlf(out, "");
        push_crlf(out, &format!("--{rel_boundary}"));
        push_crlf(
            out,
            &format!("Content-Type: multipart/alternative; boundary=\"{alt_boundary}\""),
        );
        push_crlf(out, "");
        write_alternative_parts(out, alt_boundary, &compiled.text, html_doc);

        for image in &compiled.inline_images {
            push_crlf(out, &format!("--{rel_boundary}"));
            push_crlf(
                out,
                &format!(
                    "Content-Type: {}; name=\"{}\"",
                    image.mime_type, image.filename
                ),
            );
            push_crlf(out, "Content-Transfer-Encoding: base64");
            push_crlf(out, &format!("Content-ID: <{}>", image.cid));
            push_crlf(
                out,
                &format!(
                    "Content-Disposition: inline; filename=\"{}\"",
                    image.filename
                ),
            );
            push_crlf(out, "");
            write_base64_wrapped(out, &image.bytes);
        }
        push_crlf(out, &format!("--{rel_boundary}--"));
    }
}

fn push_crlf(out: &mut String, line: &str) {
    out.push_str(line);
    out.push_str("\r\n");
}

fn write_alternative_parts(out: &mut String, boundary: &str, text: &str, html: &str) {
    push_crlf(out, &format!("--{boundary}"));
    push_crlf(out, "Content-Type: text/plain; charset=utf-8");
    push_crlf(out, "Content-Transfer-Encoding: base64");
    push_crlf(out, "");
    write_base64_wrapped(out, text.as_bytes());

    push_crlf(out, &format!("--{boundary}"));
    push_crlf(out, "Content-Type: text/html; charset=utf-8");
    push_crlf(out, "Content-Transfer-Encoding: base64");
    push_crlf(out, "");
    write_base64_wrapped(out, html.as_bytes());

    push_crlf(out, &format!("--{boundary}--"));
}

fn write_base64_wrapped(out: &mut String, bytes: &[u8]) {
    let encoded = BASE64.encode(bytes);
    if encoded.is_empty() {
        return;
    }
    let raw = encoded.as_bytes();
    for chunk in raw.chunks(MIME_WRAP) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
        out.push_str("\r\n");
    }
}

/// Sanitize a subject line: strip CR/LF and control characters, collapse spaces.
pub fn sanitize_subject(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch == '\r' || ch == '\n' {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Encode non-ASCII subjects with RFC 2047 UTF-8 Base64 encoded-words.
fn encode_rfc2047_if_needed(subject: &str) -> String {
    if subject.is_ascii() && !subject.contains("=?") {
        return subject.to_string();
    }
    // Split on UTF-8 char boundaries so each encoded-word stays concise.
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in subject.chars() {
        if current.len() + ch.len_utf8() > 42 && !current.is_empty() {
            words.push(format!("=?UTF-8?B?{}?=", BASE64.encode(current.as_bytes())));
            current.clear();
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(format!("=?UTF-8?B?{}?=", BASE64.encode(current.as_bytes())));
    }
    words.join("\r\n ")
}

// ---------------------------------------------------------------------------
// Minimal HTML5 DOM tree (same pattern as src/reader_access.rs)
// ---------------------------------------------------------------------------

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
    fn is_element(&self) -> bool {
        self.name.is_some()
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
        for attr in attrs {
            if !existing.iter().any(|e| e.name == attr.name) {
                existing.push(attr);
            }
        }
    }
    fn remove_from_parent(&self, target: &Rc<Node>) {
        target.detach();
    }
    fn reparent_children(&self, node: &Rc<Node>, new_parent: &Rc<Node>) {
        let moved: Vec<Rc<Node>> = node.children.borrow_mut().drain(..).collect();
        for child in moved {
            *child.parent.borrow_mut() = Rc::downgrade(new_parent);
            new_parent.children.borrow_mut().push(child);
        }
    }
}

fn find_element(node: &Rc<Node>, tag: &str) -> Option<Rc<Node>> {
    if node.is_element() && node.tag().eq_ignore_ascii_case(tag) {
        return Some(node.clone());
    }
    for child in node.children.borrow().iter() {
        if let Some(found) = find_element(child, tag) {
            return Some(found);
        }
    }
    None
}

fn collect_style_text(node: &Rc<Node>, out: &mut String) {
    if node.is_element() && node.tag().eq_ignore_ascii_case("style") {
        for child in node.children.borrow().iter() {
            if let Some(t) = child.text.borrow().as_ref() {
                out.push_str(t);
                out.push('\n');
            }
        }
        return;
    }
    for child in node.children.borrow().iter() {
        collect_style_text(child, out);
    }
}

// ---------------------------------------------------------------------------
// CSS parser, variable resolver, and selector matcher
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Specificity(usize, usize, usize); // (ids, classes/attrs/pseudo-classes, tags)

#[derive(Debug, Clone)]
struct CssRule {
    selector: Selector,
    layer_rank: u8, // 0 = base design CSS, 1 = in-body `<style>` CSS
    specificity: Specificity,
    order: usize,
    declarations: Vec<(String, String)>,
}

struct Stylesheet {
    vars: HashMap<String, String>,
    rules: Vec<CssRule>,
}

#[derive(Debug, Clone)]
struct Selector {
    /// From leftmost to rightmost (target is last).
    steps: Vec<(Combinator, Compound)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    None,
    Descendant,
    Child,
}

#[derive(Debug, Clone, Default)]
struct Compound {
    tag: Option<String>, // None means `*` or omitted
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    nth_child: Option<NthChild>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NthChild {
    Even,
    Odd,
    Index(usize),
    LastChild,
}

fn strip_css_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let ch = css[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_stylesheet(design_css: &str, body_css: &str) -> Stylesheet {
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut rules = Vec::new();
    let mut order = 0usize;

    for (layer_rank, raw_css) in [(0u8, design_css), (1u8, body_css)] {
        if raw_css.trim().is_empty() {
            continue;
        }
        let cleaned = strip_css_comments(raw_css);
        let mut raw_rules: Vec<(String, Vec<(String, String)>)> = Vec::new();
        parse_css_block(&cleaned, &mut vars, &mut raw_rules);
        for (selector_group, decls) in raw_rules {
            if decls.is_empty() {
                continue;
            }
            for sel_str in split_top_level(&selector_group, ',') {
                let trimmed = sel_str.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some((selector, specificity)) = parse_selector(trimmed) {
                    rules.push(CssRule {
                        selector,
                        layer_rank,
                        specificity,
                        order,
                        declarations: decls.clone(),
                    });
                    order += 1;
                }
            }
        }
    }

    Stylesheet { vars, rules }
}

fn parse_css_block(
    css: &str,
    vars: &mut HashMap<String, String>,
    out_rules: &mut Vec<(String, Vec<(String, String)>)>,
) {
    let chars: Vec<char> = css.chars().collect();
    let len = chars.len();
    let mut i = 0;

    while i < len {
        // Skip whitespace.
        while i < len && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        // Read prelude until `{` or `;`.
        let start = i;
        let mut quote: Option<char> = None;
        while i < len {
            let c = chars[i];
            if let Some(q) = quote {
                if c == '\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if c == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if c == '"' || c == '\'' {
                quote = Some(c);
                i += 1;
                continue;
            }
            if c == '{' || c == ';' {
                break;
            }
            i += 1;
        }
        let prelude: String = chars[start..i].iter().collect();
        let prelude = prelude.trim();
        if i >= len {
            break;
        }
        if chars[i] == ';' {
            // Standalone at-rule like `@charset` or `@import` — skip.
            i += 1;
            continue;
        }

        // Match balanced `{ ... }`.
        let body_start = i + 1;
        let mut depth = 1usize;
        i += 1;
        let mut quote: Option<char> = None;
        while i < len && depth > 0 {
            let c = chars[i];
            if let Some(q) = quote {
                if c == '\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if c == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if c == '"' || c == '\'' {
                quote = Some(c);
            } else if c == '{' {
                depth += 1;
            } else if c == '}' {
                depth -= 1;
            }
            i += 1;
        }
        let body_end = if depth == 0 { i - 1 } else { i };
        let body: String = chars[body_start..body_end].iter().collect();

        if prelude.starts_with('@') {
            let lower = prelude.to_ascii_lowercase();
            // Unwrap `@layer ... { ... }` so design rules inside layers apply.
            if lower.starts_with("@layer")
                || (lower.starts_with("@media") && media_matches_email(prelude))
            {
                parse_css_block(&body, vars, out_rules);
            }
            // Skip `@media (prefers-color-scheme: dark)`, `@media print`,
            // `@keyframes`, `@font-face`, `@supports`, etc.
            continue;
        }

        let decls = parse_declarations(&body);
        if decls.is_empty() {
            continue;
        }

        // Collect custom properties from `:root`, `html`, or `body` (light mode only).
        let sets_root_vars = split_top_level(prelude, ',').iter().any(|s| {
            let t = s.trim().to_ascii_lowercase();
            t == ":root" || t == "html" || t == "body"
        });
        if sets_root_vars {
            for (prop, val) in &decls {
                if prop.starts_with("--") {
                    vars.insert(prop.clone(), val.clone());
                }
            }
        }

        out_rules.push((prelude.to_string(), decls));
    }
}

fn parse_declarations(body: &str) -> Vec<(String, String)> {
    let mut decls = Vec::new();
    for part in split_top_level(body, ';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(colon) = trimmed.find(':') {
            let prop = trimmed[..colon].trim();
            let val = trimmed[colon + 1..].trim();
            if prop.is_empty() || val.is_empty() {
                continue;
            }
            // Preserve custom-property case sensitivity; lowercase normal CSS props.
            let norm_prop = if prop.starts_with("--") {
                prop.to_string()
            } else {
                prop.to_ascii_lowercase()
            };
            // Strip `!important` marker for clean inline output (normal rules still merge).
            let norm_val = val
                .strip_suffix("!important")
                .map(str::trim)
                .unwrap_or(val)
                .to_string();
            decls.push((norm_prop, norm_val));
        }
    }
    decls
}

fn split_top_level(input: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut quote: Option<char> = None;
    let mut iter = input.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if let Some(q) = quote {
            if ch == '\\' {
                let _ = iter.next();
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            c if c == delim && paren == 0 && bracket == 0 => {
                parts.push(&input[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn resolve_css_vars(value: &str, vars: &HashMap<String, String>, depth: usize) -> Option<String> {
    if depth >= MAX_VAR_DEPTH {
        return None;
    }
    if !value.contains("var(") {
        return Some(value.to_string());
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find("var(") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 4..];
        let mut paren = 1usize;
        let mut end = None;
        let mut quote: Option<char> = None;
        let mut iter = after.char_indices();
        while let Some((idx, ch)) = iter.next() {
            if let Some(q) = quote {
                if ch == '\\' {
                    let _ = iter.next();
                } else if ch == q {
                    quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => paren += 1,
                ')' => {
                    paren -= 1;
                    if paren == 0 {
                        end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end_idx = end?;
        let inner = &after[..end_idx];
        let args = split_top_level(inner, ',');
        let name = args[0].trim();
        let replacement = if let Some(val) = vars.get(name) {
            resolve_css_vars(val, vars, depth + 1)?
        } else if args.len() > 1 {
            let fallback = inner[args[0].len() + 1..].trim();
            resolve_css_vars(fallback, vars, depth + 1)?
        } else {
            return None;
        };
        if replacement.trim().is_empty() {
            return None;
        }
        out.push_str(&replacement);
        rest = &after[end_idx + 1..];
    }
    out.push_str(rest);
    if out.contains("var(") {
        None
    } else {
        Some(out)
    }
}

/// Evaluate `@media` queries against the 680px light-mode email viewport.
fn media_matches_email(prelude: &str) -> bool {
    let query = prelude
        .trim()
        .strip_prefix("@media")
        .or_else(|| prelude.trim().get(6..))
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if query.is_empty() {
        return false;
    }
    // Reject any comma-separated query? Evaluate each branch with OR semantics.
    split_top_level(&query, ',').into_iter().any(|branch| {
        let b = branch.trim();
        if b.is_empty() {
            return false;
        }
        if b.contains("prefers-color-scheme")
            || b.contains("print")
            || b.contains("speech")
            || b.contains("hover")
            || b.contains("pointer")
            || b.contains("prefers-reduced-motion")
            || b.contains("prefers-contrast")
        {
            return false;
        }
        // Extract all parenthesized feature clauses `(name: value)`.
        let mut cursor = b;
        let mut saw_feature = false;
        while let Some(open) = cursor.find('(') {
            let after = &cursor[open + 1..];
            let Some(close) = after.find(')') else {
                return false;
            };
            let clause = after[..close].trim();
            saw_feature = true;
            if let Some((feat, val)) = clause.split_once(':') {
                let feat = feat.trim();
                let val = val.trim();
                match feat {
                    "max-width" => {
                        let Some(px) = parse_css_length_px(val) else {
                            return false;
                        };
                        if EMAIL_VIEWPORT_WIDTH_PX > px {
                            return false;
                        }
                    }
                    "min-width" => {
                        let Some(px) = parse_css_length_px(val) else {
                            return false;
                        };
                        if EMAIL_VIEWPORT_WIDTH_PX < px {
                            return false;
                        }
                    }
                    _ => return false,
                }
            } else {
                return false;
            }
            cursor = &after[close + 1..];
        }
        saw_feature || b == "all" || b == "screen"
    })
}

fn parse_css_length_px(raw: &str) -> Option<f64> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "0" {
        return Some(0.0);
    }
    if let Some(num) = s.strip_suffix("px") {
        return num.trim().parse::<f64>().ok();
    }
    if let Some(num) = s.strip_suffix("rem") {
        return num.trim().parse::<f64>().ok().map(|v| v * ROOT_FONT_PX);
    }
    if let Some(num) = s.strip_suffix("em") {
        return num.trim().parse::<f64>().ok().map(|v| v * ROOT_FONT_PX);
    }
    if let Some(num) = s.strip_suffix("vw") {
        return num
            .trim()
            .parse::<f64>()
            .ok()
            .map(|v| v * (EMAIL_VIEWPORT_WIDTH_PX / 100.0));
    }
    if let Some(num) = s.strip_suffix("vh") {
        return num
            .trim()
            .parse::<f64>()
            .ok()
            .map(|v| v * (EMAIL_VIEWPORT_HEIGHT_PX / 100.0));
    }
    None
}

fn format_px(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 0.01 {
        format!("{}px", rounded.round() as i64)
    } else {
        format!("{rounded:.2}px")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// Normalize modern CSS values for broad email-client compatibility:
/// - CSS Color Level 4 `rgb(R G B / A%)` -> `rgba(R, G, B, a)`
/// - `width: min(100%, <len>)` -> `width: 100%; max-width: <px>`
/// - `clamp()`, `min()`, `max()`, and standalone `vw`/`vh` -> concrete `px`
fn normalize_css_value(prop: &str, value: &str) -> Vec<(String, String)> {
    let v = normalize_css_color4(value);

    // Special case: `width: min(100%, 22rem)` -> `width: 100%; max-width: 352px`.
    if prop == "width" {
        if let Some(inner) = v
            .trim()
            .strip_prefix("min(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let args = split_top_level(inner, ',');
            if args.len() == 2 && args[0].trim() == "100%" {
                if let Some(px) = parse_css_length_px(args[1].trim()) {
                    return vec![
                        ("width".to_string(), "100%".to_string()),
                        ("max-width".to_string(), format_px(px)),
                    ];
                }
            }
        }
    }

    let resolved = resolve_math_and_viewport_units(&v);
    vec![(prop.to_string(), resolved)]
}

fn normalize_css_color4(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.to_ascii_lowercase().find("rgb(") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 4..];
        let Some(end) = after.find(')') else {
            out.push_str(&rest[pos..]);
            return out;
        };
        let inner = after[..end].trim();
        if let Some((channels, alpha_raw)) = inner.split_once('/') {
            let nums: Vec<&str> = channels.split_whitespace().collect();
            let alpha_str = alpha_raw.trim();
            let alpha = if let Some(pct) = alpha_str.strip_suffix('%') {
                pct.trim().parse::<f64>().ok().map(|p| p / 100.0)
            } else {
                alpha_str.parse::<f64>().ok()
            };
            if nums.len() == 3 {
                if let Some(a) = alpha {
                    let a_fmt = format!("{a:.3}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string();
                    out.push_str(&format!(
                        "rgba({}, {}, {}, {})",
                        nums[0], nums[1], nums[2], a_fmt
                    ));
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        out.push_str(&rest[pos..pos + 4 + end + 1]);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn resolve_math_and_viewport_units(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let next_fn = ["clamp(", "min(", "max("]
            .into_iter()
            .filter_map(|name| lower.find(name).map(|idx| (idx, name)))
            .min_by_key(|(idx, _)| *idx);
        let Some((pos, fname)) = next_fn else {
            out.push_str(rest);
            break;
        };
        // Avoid matching `minmax(`.
        if fname == "min(" && lower[..pos].ends_with("max") {
            out.push_str(&rest[..pos + fname.len()]);
            rest = &rest[pos + fname.len()..];
            continue;
        }
        if fname == "max(" && lower[..pos].ends_with("min") {
            out.push_str(&rest[..pos + fname.len()]);
            rest = &rest[pos + fname.len()..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos + fname.len()..];
        let mut paren = 1usize;
        let mut end = None;
        for (idx, ch) in after.char_indices() {
            match ch {
                '(' => paren += 1,
                ')' => {
                    paren -= 1;
                    if paren == 0 {
                        end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end_idx) = end else {
            out.push_str(&rest[pos..]);
            break;
        };
        let inner = &after[..end_idx];
        let args: Vec<Option<f64>> = split_top_level(inner, ',')
            .into_iter()
            .map(parse_css_length_px)
            .collect();
        let evaluated = match fname {
            "clamp(" if args.len() == 3 => match (args[0], args[1], args[2]) {
                (Some(lo), Some(pref), Some(hi)) => Some(pref.max(lo).min(hi)),
                _ => None,
            },
            "min(" if !args.is_empty() && args.iter().all(Option::is_some) => {
                args.into_iter().flatten().reduce(f64::min)
            }
            "max(" if !args.is_empty() && args.iter().all(Option::is_some) => {
                args.into_iter().flatten().reduce(f64::max)
            }
            _ => None,
        };
        if let Some(px) = evaluated {
            out.push_str(&format_px(px));
        } else {
            out.push_str(&rest[pos..pos + fname.len() + end_idx + 1]);
        }
        rest = &after[end_idx + 1..];
    }

    // Replace any remaining standalone `<number>vw` or `<number>vh` tokens.
    replace_viewport_tokens(&out)
}

fn replace_viewport_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let ch = input[i..].chars().next().unwrap();
        if ch.is_ascii_digit()
            || ch == '.'
            || (ch == '-' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit())
        {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let num_str = &input[start..i];
            if i + 2 <= bytes.len() {
                let unit = &input[i..i + 2];
                let after_ok = i + 2 == bytes.len() || !bytes[i + 2].is_ascii_alphanumeric();
                if after_ok && unit.eq_ignore_ascii_case("vw") {
                    if let Ok(v) = num_str.parse::<f64>() {
                        out.push_str(&format_px(v * (EMAIL_VIEWPORT_WIDTH_PX / 100.0)));
                        i += 2;
                        continue;
                    }
                } else if after_ok && unit.eq_ignore_ascii_case("vh") {
                    if let Ok(v) = num_str.parse::<f64>() {
                        out.push_str(&format_px(v * (EMAIL_VIEWPORT_HEIGHT_PX / 100.0)));
                        i += 2;
                        continue;
                    }
                }
            }
            out.push_str(num_str);
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_selector(raw: &str) -> Option<(Selector, Specificity)> {
    // Skip uninlinable pseudo-elements and interactive pseudo-classes.
    let lower = raw.to_ascii_lowercase();
    if lower.contains("::before")
        || lower.contains("::after")
        || lower.contains("::marker")
        || lower.contains("::selection")
        || lower.contains("::placeholder")
        || lower.contains(":hover")
        || lower.contains(":focus")
        || lower.contains(":active")
        || lower.contains(":visited")
        || lower.contains(":root")
        || lower == "*"
    {
        return None;
    }
    // Unwrap simple `:where(...)` / `:is(...)` only if used standalone at start of reset rules.
    if lower.starts_with(":where(") || lower.contains(":where(") {
        return None;
    }
    // Skip sibling combinators we do not evaluate.
    if raw.contains('+') || raw.contains('~') {
        return None;
    }

    let mut steps = Vec::new();
    let mut spec = Specificity(0, 0, 0);
    let mut next_comb = Combinator::None;
    let chars: Vec<char> = raw.trim().chars().collect();
    let mut i = 0;

    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            if !steps.is_empty() && next_comb == Combinator::None {
                next_comb = Combinator::Descendant;
            }
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if chars[i] == '>' {
            next_comb = Combinator::Child;
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            continue;
        }

        let mut compound = Compound::default();
        let mut matched_any = false;

        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '>' {
            matched_any = true;
            match chars[i] {
                '*' => {
                    i += 1;
                }
                '#' => {
                    i += 1;
                    let start = i;
                    while i < chars.len() && is_ident_char(chars[i]) {
                        i += 1;
                    }
                    let id: String = chars[start..i].iter().collect();
                    if id.is_empty() {
                        return None;
                    }
                    compound.id = Some(id);
                    spec.0 += 1;
                }
                '.' => {
                    i += 1;
                    let start = i;
                    while i < chars.len() && is_ident_char(chars[i]) {
                        i += 1;
                    }
                    let cls: String = chars[start..i].iter().collect();
                    if cls.is_empty() {
                        return None;
                    }
                    compound.classes.push(cls);
                    spec.1 += 1;
                }
                '[' => {
                    i += 1;
                    let start = i;
                    while i < chars.len() && chars[i] != ']' {
                        i += 1;
                    }
                    if i >= chars.len() {
                        return None;
                    }
                    let expr: String = chars[start..i].iter().collect();
                    i += 1; // skip `]`
                    if let Some((attr, val)) = expr.split_once('=') {
                        let clean_attr = attr.trim().to_ascii_lowercase();
                        let clean_val = val.trim().trim_matches('"').trim_matches('\'').to_string();
                        compound.attrs.push((clean_attr, Some(clean_val)));
                    } else {
                        compound
                            .attrs
                            .push((expr.trim().to_ascii_lowercase(), None));
                    }
                    spec.1 += 1;
                }
                ':' => {
                    i += 1;
                    let start = i;
                    while i < chars.len() && (is_ident_char(chars[i]) || chars[i] == '-') {
                        i += 1;
                    }
                    let pseudo: String = chars[start..i].iter().collect();
                    let pseudo_lower = pseudo.to_ascii_lowercase();
                    if i < chars.len() && chars[i] == '(' {
                        i += 1;
                        let arg_start = i;
                        let mut depth = 1;
                        while i < chars.len() && depth > 0 {
                            if chars[i] == '(' {
                                depth += 1;
                            } else if chars[i] == ')' {
                                depth -= 1;
                            }
                            i += 1;
                        }
                        let arg: String = chars[arg_start..i.saturating_sub(1)].iter().collect();
                        let arg = arg.trim().to_ascii_lowercase();
                        if pseudo_lower == "nth-child" {
                            compound.nth_child = match arg.as_str() {
                                "even" | "2n" => Some(NthChild::Even),
                                "odd" | "2n+1" => Some(NthChild::Odd),
                                other => other.parse::<usize>().ok().map(NthChild::Index),
                            };
                            compound.nth_child?;
                            spec.1 += 1;
                        } else {
                            return None;
                        }
                    } else if pseudo_lower == "first-child" {
                        compound.nth_child = Some(NthChild::Index(1));
                        spec.1 += 1;
                    } else if pseudo_lower == "last-child" {
                        compound.nth_child = Some(NthChild::LastChild);
                        spec.1 += 1;
                    } else {
                        return None;
                    }
                }
                c if is_ident_char(c) => {
                    let start = i;
                    while i < chars.len() && is_ident_char(chars[i]) {
                        i += 1;
                    }
                    let tag: String = chars[start..i].iter().collect();
                    compound.tag = Some(tag.to_ascii_lowercase());
                    spec.2 += 1;
                }
                _ => return None,
            }
        }

        if matched_any {
            let comb = if steps.is_empty() {
                Combinator::None
            } else if next_comb == Combinator::None {
                Combinator::Descendant
            } else {
                next_comb
            };
            steps.push((comb, compound));
            next_comb = Combinator::None;
        }
    }

    if steps.is_empty() {
        None
    } else {
        Some((Selector { steps }, spec))
    }
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'
}

fn element_matches_compound(node: &Rc<Node>, compound: &Compound) -> bool {
    if !node.is_element() {
        return false;
    }
    if let Some(tag) = &compound.tag {
        if !node.tag().eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if let Some(id) = &compound.id {
        if node.attr("id").as_deref() != Some(id.as_str()) {
            return false;
        }
    }
    if !compound.classes.is_empty() {
        let attr_cls = node.attr("class").unwrap_or_default();
        let classes: Vec<&str> = attr_cls.split_whitespace().collect();
        for needed in &compound.classes {
            if !classes.iter().any(|c| c == needed) {
                return false;
            }
        }
    }
    for (attr, expected) in &compound.attrs {
        let actual = node.attr(attr);
        match expected {
            None => {
                if actual.is_none() {
                    return false;
                }
            }
            Some(exp) => {
                if !actual
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(exp))
                {
                    return false;
                }
            }
        }
    }
    if let Some(nth) = compound.nth_child {
        let Some((pos, total)) = element_index_and_count(node) else {
            return false;
        };
        let ok = match nth {
            NthChild::Even => pos % 2 == 0,
            NthChild::Odd => pos % 2 == 1,
            NthChild::Index(target) => pos == target,
            NthChild::LastChild => pos == total,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn element_index_and_count(node: &Rc<Node>) -> Option<(usize, usize)> {
    let parent = node.parent()?;
    let mut total = 0usize;
    let mut found = None;
    for child in parent.children.borrow().iter() {
        if child.is_element() {
            total += 1;
            if Rc::ptr_eq(child, node) {
                found = Some(total);
            }
        }
    }
    found.map(|pos| (pos, total))
}

fn element_matches_selector(node: &Rc<Node>, selector: &Selector) -> bool {
    let Some(last) = selector.steps.last() else {
        return false;
    };
    if !element_matches_compound(node, &last.1) {
        return false;
    }
    match_ancestors(node, &selector.steps[..selector.steps.len() - 1], last.0)
}

fn match_ancestors(
    node: &Rc<Node>,
    remaining: &[(Combinator, Compound)],
    combinator_from_prev: Combinator,
) -> bool {
    let Some(last) = remaining.last() else {
        return true;
    };
    let mut cursor = node.parent();
    match combinator_from_prev {
        Combinator::Child => {
            if let Some(parent) = cursor {
                if parent.is_element() && element_matches_compound(&parent, &last.1) {
                    return match_ancestors(&parent, &remaining[..remaining.len() - 1], last.0);
                }
            }
            false
        }
        Combinator::Descendant | Combinator::None => {
            while let Some(ancestor) = cursor {
                if ancestor.is_element()
                    && element_matches_compound(&ancestor, &last.1)
                    && match_ancestors(&ancestor, &remaining[..remaining.len() - 1], last.0)
                {
                    return true;
                }
                cursor = ancestor.parent();
            }
            false
        }
    }
}

fn compute_element_styles(
    node: &Rc<Node>,
    sheet: &Stylesheet,
    inherited_vars: &HashMap<String, String>,
) -> (Vec<(String, String)>, HashMap<String, String>) {
    let mut matched: Vec<&CssRule> = sheet
        .rules
        .iter()
        .filter(|rule| element_matches_selector(node, &rule.selector))
        .collect();
    matched.sort_by(|a, b| {
        a.layer_rank
            .cmp(&b.layer_rank)
            .then(a.specificity.cmp(&b.specificity))
            .then(a.order.cmp(&b.order))
    });

    // Pass 1: accumulate custom properties (`--*`) in cascade order so scoped
    // variables declared on an element apply to both itself and its descendants.
    let mut local_vars = inherited_vars.clone();
    let inline_decls = node
        .attr("style")
        .map(|s| parse_declarations(&s))
        .unwrap_or_default();

    for rule in &matched {
        for (prop, val) in &rule.declarations {
            if prop.starts_with("--") {
                local_vars.insert(prop.clone(), val.clone());
            }
        }
    }
    for (prop, val) in &inline_decls {
        if prop.starts_with("--") {
            local_vars.insert(prop.clone(), val.clone());
        }
    }

    // Pass 2: resolve normal declarations against `local_vars`, dropping any
    // declaration with an unresolved `var(--...)` (never emitting broken CSS).
    let mut decls: Vec<(String, String)> = Vec::new();
    for rule in &matched {
        for (prop, val) in &rule.declarations {
            if prop.starts_with("--") {
                continue;
            }
            if let Some(resolved) = resolve_css_vars(val, &local_vars, 0) {
                for (np, nv) in normalize_css_value(prop, &resolved) {
                    set_decl(&mut decls, &np, &nv);
                }
            }
        }
    }

    // Existing inline styles always win over stylesheet rules.
    for (prop, val) in &inline_decls {
        if prop.starts_with("--") {
            continue;
        }
        if let Some(resolved) = resolve_css_vars(val, &local_vars, 0) {
            for (np, nv) in normalize_css_value(prop, &resolved) {
                set_decl(&mut decls, &np, &nv);
            }
        }
    }

    // Collapse single-column CSS grids to `display: block` so email clients and
    // AppKit's HTML-to-NSAttributedString converter never narrow or distort them.
    let is_grid = decls
        .iter()
        .any(|(k, v)| k == "display" && v.trim().eq_ignore_ascii_case("grid"));
    let is_single_col = decls
        .iter()
        .any(|(k, v)| k == "grid-template-columns" && v.trim().eq_ignore_ascii_case("1fr"));
    if is_grid && is_single_col {
        set_decl(&mut decls, "display", "block");
        decls.retain(|(k, _)| k != "grid-template-columns" && k != "place-items");
    }

    (decls, local_vars)
}

fn set_decl(decls: &mut Vec<(String, String)>, prop: &str, value: &str) {
    if let Some((_, existing)) = decls.iter_mut().find(|(k, _)| k == prop) {
        *existing = value.to_string();
    } else {
        decls.push((prop.to_string(), value.to_string()));
    }
}

fn serialize_decls(decls: &[(String, String)]) -> String {
    decls
        .iter()
        .map(|(k, v)| format!("{k}:{v}"))
        .collect::<Vec<_>>()
        .join(";")
}

fn inline_styles_recursive(
    parent: &Rc<Node>,
    sheet: &Stylesheet,
    inherited_vars: &HashMap<String, String>,
) {
    let children: Vec<Rc<Node>> = parent.children.borrow().clone();
    for child in children {
        if !child.is_element() {
            continue;
        }
        let tag = child.tag().to_ascii_lowercase();
        if matches!(
            tag.as_str(),
            "script" | "noscript" | "style" | "iframe" | "object" | "embed" | "svg"
        ) {
            continue;
        }
        let (decls, child_vars) = compute_element_styles(&child, sheet, inherited_vars);
        if !decls.is_empty() {
            child.set("style", &serialize_decls(&decls));
        }
        inline_styles_recursive(&child, sheet, &child_vars);
    }
}

// ---------------------------------------------------------------------------
// Sanitization, checkboxes, SVGs, and CID image extraction
// ---------------------------------------------------------------------------

struct TransformCtx<'a> {
    extract_cid_images: bool,
    inline_images: &'a mut Vec<InlineImage>,
    image_counter: &'a mut usize,
    saw_script: bool,
    saw_svg: bool,
    saw_clipboard_image: &'a mut bool,
}

fn transform_children(parent: &Rc<Node>, ctx: &mut TransformCtx<'_>) {
    let snapshot: Vec<Rc<Node>> = parent.children.borrow().clone();
    for child in snapshot {
        if !child.is_element() {
            continue;
        }
        let tag = child.tag().to_ascii_lowercase();
        match tag.as_str() {
            "script" => {
                ctx.saw_script = true;
                child.detach();
                continue;
            }
            "noscript" | "style" | "iframe" | "object" | "embed" | "form" | "button" | "select"
            | "textarea" => {
                child.detach();
                continue;
            }
            "input" => {
                let input_type = child.attr("type").unwrap_or_default().to_ascii_lowercase();
                if input_type == "checkbox" {
                    let mark = if child.has("checked") { "☑ " } else { "☐ " };
                    replace_node(&child, Node::new_text(mark.to_string()));
                } else {
                    child.detach();
                }
                continue;
            }
            "svg" => {
                ctx.saw_svg = true;
                let fallback = extract_svg_label(&child)
                    .map(|l| format!("[{l}]"))
                    .unwrap_or_else(|| "[Graphic]".to_string());
                replace_node(&child, Node::new_text(fallback));
                continue;
            }
            _ => {}
        }

        // Strip event handlers (`on*`) and Papyrus-internal authoring attributes.
        child.attrs.borrow_mut().retain(|a| {
            let name = a.name.local.to_ascii_lowercase();
            let name: &str = &name;
            !name.starts_with("on")
                && name != "class"
                && name != "contenteditable"
                && !name.starts_with("data-papyrus-")
        });

        // Neutralize unsafe URL schemes on href / src.
        for attr_name in ["href", "src"] {
            if let Some(val) = child.attr(attr_name) {
                let trimmed = val.trim();
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("javascript:") || lower.starts_with("vbscript:") {
                    child.remove(attr_name);
                }
            }
        }

        // Handle embedded raster images.
        if tag == "img" {
            if let Some(src) = child.attr("src") {
                if let Some((mime_type, ext, bytes)) = decode_safe_data_image(&src) {
                    if ctx.extract_cid_images {
                        *ctx.image_counter += 1;
                        let n = *ctx.image_counter;
                        let cid = format!("img-{n}@papyrus.local");
                        let filename = format!("image-{n}.{ext}");
                        ctx.inline_images.push(InlineImage {
                            cid: cid.clone(),
                            mime_type,
                            filename,
                            bytes,
                        });
                        child.set("src", &format!("cid:{cid}"));
                    } else {
                        *ctx.saw_clipboard_image = true;
                    }
                }
            }
        }

        transform_children(&child, ctx);
    }
}

fn replace_node(target: &Rc<Node>, replacement: Rc<Node>) {
    let Some(parent) = target.parent() else {
        return;
    };
    let mut children = parent.children.borrow_mut();
    if let Some(pos) = children.iter().position(|c| Rc::ptr_eq(c, target)) {
        *replacement.parent.borrow_mut() = Rc::downgrade(&parent);
        children[pos] = replacement;
        *target.parent.borrow_mut() = Weak::new();
    }
}

fn extract_svg_label(svg: &Rc<Node>) -> Option<String> {
    if let Some(label) = svg.attr("aria-label") {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Some(title) = find_element(svg, "title") {
        let mut buf = String::new();
        collect_all_text(&title, &mut buf);
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn collect_all_text(node: &Rc<Node>, out: &mut String) {
    if let Some(t) = node.text.borrow().as_ref() {
        out.push_str(t);
    }
    for child in node.children.borrow().iter() {
        collect_all_text(child, out);
    }
}

fn decode_safe_data_image(src: &str) -> Option<(String, &'static str, Vec<u8>)> {
    let rest = src.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let meta_lower = meta.to_ascii_lowercase();
    if !meta_lower.ends_with(";base64") {
        return None;
    }
    let mime = meta_lower.strip_suffix(";base64")?.trim();
    let (canonical_mime, ext) = match mime {
        "image/png" => ("image/png", "png"),
        "image/jpeg" | "image/jpg" => ("image/jpeg", "jpg"),
        "image/gif" => ("image/gif", "gif"),
        "image/webp" => ("image/webp", "webp"),
        _ => return None,
    };
    let clean_b64: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = BASE64.decode(clean_b64).ok()?;
    Some((canonical_mime.to_string(), ext, bytes))
}

// ---------------------------------------------------------------------------
// HTML serializer
// ---------------------------------------------------------------------------

fn is_void_element(tag: &str) -> bool {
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

fn serialize_html(node: &Rc<Node>, out: &mut String) {
    if let Some(text) = node.text.borrow().as_ref() {
        out.push_str(&escape_text(text));
        return;
    }
    if !node.is_element() {
        return;
    }
    let tag = node.tag().to_ascii_lowercase();
    out.push('<');
    out.push_str(&tag);
    for attr in node.attrs.borrow().iter() {
        out.push(' ');
        out.push_str(&attr.name.local);
        out.push_str("=\"");
        out.push_str(&escape_attr(&attr.value));
        out.push('"');
    }
    out.push('>');
    if is_void_element(&tag) {
        return;
    }
    for child in node.children.borrow().iter() {
        serialize_html(child, out);
    }
    out.push_str("</");
    out.push_str(&tag);
    out.push('>');
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_attr(text: &str) -> String {
    escape_text(text)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ---------------------------------------------------------------------------
// Plain-text fallback renderer
// ---------------------------------------------------------------------------

#[derive(Default)]
struct TextState {
    list_depth: usize,
    ordered_index: Vec<Option<usize>>,
}

fn render_plain_text(node: &Rc<Node>, out: &mut String, state: &mut TextState) {
    if let Some(text) = node.text.borrow().as_ref() {
        let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            if !out.is_empty()
                && !out.ends_with(['\n', ' ', '\t'])
                && !text.starts_with(char::is_whitespace)
            {
                // Preserve inline punctuation adjacency.
            } else if !out.is_empty() && !out.ends_with(['\n', ' ', '\t']) {
                out.push(' ');
            }
            if text.starts_with(char::is_whitespace)
                && !out.is_empty()
                && !out.ends_with(['\n', ' '])
            {
                out.push(' ');
            }
            out.push_str(&collapsed);
            if text.ends_with(char::is_whitespace) && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        return;
    }
    if !node.is_element() {
        return;
    }
    let tag = node.tag().to_ascii_lowercase();
    match tag.as_str() {
        "br" => {
            out.push('\n');
        }
        "hr" => {
            ensure_blank_line(out);
            out.push_str("---\n\n");
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            ensure_blank_line(out);
            for child in node.children.borrow().iter() {
                render_plain_text(child, out, state);
            }
            out.push_str("\n\n");
        }
        "p" | "blockquote" | "section" | "aside" | "header" | "footer" | "figure" | "caption"
        | "div" => {
            let block = matches!(
                tag.as_str(),
                "p" | "blockquote"
                    | "section"
                    | "aside"
                    | "header"
                    | "footer"
                    | "figure"
                    | "caption"
                    | "div"
            );
            if block {
                ensure_newline(out);
            }
            for child in node.children.borrow().iter() {
                render_plain_text(child, out, state);
            }
            if block {
                ensure_blank_line(out);
            }
        }
        "ul" => {
            ensure_newline(out);
            state.list_depth += 1;
            state.ordered_index.push(None);
            for child in node.children.borrow().iter() {
                render_plain_text(child, out, state);
            }
            state.ordered_index.pop();
            state.list_depth = state.list_depth.saturating_sub(1);
            ensure_blank_line(out);
        }
        "ol" => {
            ensure_newline(out);
            state.list_depth += 1;
            state.ordered_index.push(Some(1));
            for child in node.children.borrow().iter() {
                render_plain_text(child, out, state);
            }
            state.ordered_index.pop();
            state.list_depth = state.list_depth.saturating_sub(1);
            ensure_blank_line(out);
        }
        "li" => {
            ensure_newline(out);
            let indent = "  ".repeat(state.list_depth.saturating_sub(1));
            out.push_str(&indent);
            if let Some(Some(n)) = state.ordered_index.last_mut() {
                out.push_str(&format!("{n}. "));
                *n += 1;
            } else {
                out.push_str("- ");
            }
            for child in node.children.borrow().iter() {
                render_plain_text(child, out, state);
            }
            ensure_newline(out);
        }
        "tr" => {
            ensure_newline(out);
            let cells: Vec<Rc<Node>> = node
                .children
                .borrow()
                .iter()
                .filter(|c| {
                    c.is_element() && matches!(c.tag().to_ascii_lowercase().as_str(), "th" | "td")
                })
                .cloned()
                .collect();
            let mut row_parts = Vec::new();
            for cell in cells {
                let mut cell_buf = String::new();
                for ch in cell.children.borrow().iter() {
                    render_plain_text(ch, &mut cell_buf, state);
                }
                row_parts.push(cell_buf.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            out.push_str(&row_parts.join(" | "));
            out.push('\n');
        }
        "a" => {
            let mut label = String::new();
            for child in node.children.borrow().iter() {
                render_plain_text(child, &mut label, state);
            }
            let label = label.trim();
            let href = node.attr("href").unwrap_or_default();
            let href = href.trim();
            if !label.is_empty() {
                out.push_str(label);
                if !href.is_empty() && href != label {
                    out.push_str(&format!(" ({href})"));
                }
            } else if !href.is_empty() {
                out.push_str(href);
            }
        }
        "img" => {
            if let Some(alt) = node.attr("alt") {
                let trimmed = alt.trim();
                if !trimmed.is_empty() {
                    out.push_str(&format!("[Image: {trimmed}]"));
                }
            }
        }
        _ => {
            for child in node.children.borrow().iter() {
                render_plain_text(child, out, state);
            }
        }
    }
}

fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn ensure_blank_line(out: &mut String) {
    if out.is_empty() {
        return;
    }
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

fn normalize_plain_text(raw: &str) -> String {
    let mut lines = Vec::new();
    let mut blank_run = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run == 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(trimmed.to_string());
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Unit tests (UT-PAP-1274)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // CONFORMANCE: REQ-PAP-473 / UT-PAP-1274
    // COUNTEREXAMPLE: unresolved `var(--pap-...)` leaks into inline styles, dark-mode CSS overrides light colors, or `@layer` rules fail to apply.
    #[test]
    fn ut_pap_1274_css_inlining_and_design_styles() {
        let editorial = std::fs::read_to_string("designs/editorial/styles.css")
            .expect("read editorial styles from working directory");
        let prestige = std::fs::read_to_string("designs/prestige/styles.css")
            .expect("read prestige styles from working directory");

        let body = r#"
            <h1>Quarterly Report</h1>
            <aside class="pap-info-box"><p class="pap-info-box-title">Key takeaway</p><p style="color:#123456">Inline override wins.</p></aside>
            <table class="pap-data-table"><thead><tr><th>Item</th><th>Value</th></tr></thead><tbody><tr><td>A</td><td>1</td></tr><tr><td>B</td><td>2</td></tr></tbody></table>
        "#;

        for (name, css) in [
            ("editorial", editorial.as_str()),
            ("prestige", prestige.as_str()),
        ] {
            let compiled = compile_for_email("Quarterly Report", body, css, false);
            assert!(
                !compiled.html.contains("var(--"),
                "{name}: unresolved CSS variable leaked: {}",
                compiled.html
            );
            assert!(
                compiled.html.contains("style=\""),
                "{name}: expected inline style attributes"
            );
            assert!(
                compiled.html.contains("color:#123456"),
                "{name}: existing inline style must win"
            );
            // Editorial light-mode paper is #f7f4ed, never dark #151413.
            if name == "editorial" {
                assert!(
                    compiled.html.contains("#f7f4ed"),
                    "editorial light-mode paper color missing"
                );
                assert!(
                    !compiled.html.contains("#151413"),
                    "editorial dark-mode color must not leak into email"
                );
            }
        }

        // Self-styled `@layer` rule plus in-body `<style>` override.
        let layered = "@layer papyrus-design { p { color: #111111; } }";
        let self_styled =
            r#"<style data-papyrus-imported>p { color: #cc0000; }</style><p>Hello</p>"#;
        let compiled = compile_for_email("Layered", self_styled, layered, false);
        assert!(compiled.html.contains("color:#cc0000"));
        assert!(!compiled.html.contains("<style"));
    }

    // CONFORMANCE: REQ-PAP-473 / UT-PAP-1274
    // COUNTEREXAMPLE: `<script>`, `onclick`, or `javascript:` survives sanitization, checkboxes disappear, or SVG emits raw vector markup without warning.
    #[test]
    fn ut_pap_1274_sanitization_checkboxes_and_svg() {
        let body = r#"
            <p onclick="alert(1)">Hello <a href="javascript:alert(2)">bad</a> and <a href="https://example.com">good</a></p>
            <script>alert('xss')</script>
            <ul class="pap-checklist"><li><input type="checkbox" checked>Done</li><li><input type="checkbox">Todo</li></ul>
            <svg aria-label="Sales chart"><rect width="10" height="10"></rect></svg>
        "#;
        let compiled = compile_for_email("Safe Check", body, "", false);
        assert!(!compiled.html.contains("<script"));
        assert!(!compiled.html.contains("onclick"));
        assert!(!compiled.html.contains("javascript:"));
        assert!(!compiled.html.contains("<svg"));
        assert!(compiled.html.contains("https://example.com"));
        assert!(compiled.html.contains("☑ Done"));
        assert!(compiled.html.contains("☐ Todo"));
        assert!(compiled.html.contains("[Sales chart]"));
        assert!(compiled.warnings.contains(&"scripts_omitted".to_string()));
        assert!(compiled.warnings.contains(&"svg_simplified".to_string()));
        assert!(compiled.text.contains("good (https://example.com)"));
        assert!(compiled.text.contains("☑ Done"));
        assert!(compiled.text.contains("☐ Todo"));
    }

    // CONFORMANCE: REQ-PAP-473 / UT-PAP-1274
    // COUNTEREXAMPLE: clipboard mode strips `data:` images silently or `.eml` mode leaves `data:` instead of extracting `cid:` attachments.
    #[test]
    fn ut_pap_1274_cid_extraction_vs_clipboard() {
        // 1x1 transparent PNG.
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let body = format!("<p><img alt=\"Pixel\" src=\"data:image/png;base64,{png_b64}\"></p>");

        let clip = compile_for_email("Img", &body, "", false);
        assert!(clip.inline_images.is_empty());
        assert!(clip.html.contains("data:image/png;base64,"));
        assert!(clip
            .warnings
            .contains(&"inline_images_clipboard".to_string()));

        let eml_compiled = compile_for_email("Img", &body, "", true);
        assert_eq!(eml_compiled.inline_images.len(), 1);
        let img = &eml_compiled.inline_images[0];
        assert_eq!(img.mime_type, "image/png");
        assert_eq!(img.cid, "img-1@papyrus.local");
        assert!(eml_compiled
            .html
            .contains("src=\"cid:img-1@papyrus.local\""));
        assert!(!eml_compiled.html.contains("data:image/png"));
    }

    // CONFORMANCE: REQ-PAP-473 / UT-PAP-1274
    // COUNTEREXAMPLE: CRLF in subject injects a `Bcc:` header, `X-Unsent: 1` or `X-Uniform-Type-Identifier: com.apple.mail-draft` is omitted, or non-ASCII subject is emitted raw.
    #[test]
    fn ut_pap_1274_eml_rfc5322_headers_and_subject_safety() {
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let body = format!("<p>Body</p><img src=\"data:image/png;base64,{png_b64}\">");
        let compiled = compile_for_email("Café\r\nBcc: evil@example.com", &body, "", true);
        assert_eq!(compiled.subject, "Café Bcc: evil@example.com");

        let eml = assemble_eml(&compiled);
        assert!(eml.contains("\r\n"));
        assert!(eml.contains("MIME-Version: 1.0\r\n"));
        assert!(eml.contains("X-Unsent: 1\r\n"));
        assert!(eml.contains("X-Uniform-Type-Identifier: com.apple.mail-draft\r\n"));
        assert!(eml.contains("Subject: =?UTF-8?B?"));
        assert!(!eml.contains("\r\nBcc:"));
        assert!(eml.contains("multipart/related"));
        assert!(eml.contains("multipart/alternative"));
        assert!(eml.contains("Content-ID: <img-1@papyrus.local>\r\n"));
        assert!(eml.contains("Content-Transfer-Encoding: base64\r\n"));

        let signed_bytes = b"<!doctype html><html><head><meta name=\"papyrus:signature\" content=\"sig123\"></head><body>Signed copy</body></html>";
        let eml_with_att = assemble_eml_with_attachment(
            &compiled,
            Some(EmailAttachment {
                filename: "papyrus-doc1-signed.html",
                mime_type: "text/html; charset=utf-8",
                bytes: signed_bytes,
            }),
        );
        assert!(eml_with_att.contains("Content-Type: multipart/mixed; boundary=\"=_papyrus_mix_"));
        assert!(eml_with_att.contains("multipart/related"));
        assert!(eml_with_att.contains("multipart/alternative"));
        let att_header =
            "Content-Disposition: attachment; filename=\"papyrus-doc1-signed.html\"\r\n\r\n";
        let att_start = eml_with_att
            .find(att_header)
            .expect("attachment part present")
            + att_header.len();
        let att_rest = &eml_with_att[att_start..];
        let att_end = att_rest
            .find("\r\n--")
            .expect("attachment closing boundary");
        let att_b64: String = att_rest[..att_end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let decoded = BASE64.decode(att_b64).expect("valid attachment base64");
        assert_eq!(decoded.as_slice(), signed_bytes);
    }

    // CONFORMANCE: REQ-PAP-473 / UT-PAP-1274
    // COUNTEREXAMPLE: scoped CSS variables on `.peer-invite` drop out leaving empty `border:1px solid ;`,
    // `@media (max-width: 720px)` is skipped so desktop grid runs inside 680px, `clamp()/vw` expands to
    // window width, `rgb(r g b / a%)` stays unnormalized, or outer `body` padding double-pads self-styled HTML.
    #[test]
    fn ut_pap_1274_self_styled_invite_guide_preserves_colors_and_email_layout() {
        let invite = std::fs::read_to_string("docs/invite-a-peer.html")
            .expect("read docs/invite-a-peer.html from working directory");
        let plain = std::fs::read_to_string("designs/plain/styles.css")
            .expect("read designs/plain/styles.css from working directory");

        let compiled = compile_for_email("Connect with a peer", &invite, &plain, true);
        let html = &compiled.html;

        for hex in [
            "#f7efd9", "#fffaf0", "#292720", "#ddc58c", "#b94127", "#f4ddd4",
        ] {
            assert!(
                html.to_ascii_lowercase().contains(hex),
                "expected scoped custom property color {hex} in compiled HTML"
            );
        }
        assert!(
            !html.contains("border:1px solid ;") && !html.contains("border-bottom:1px solid ;"),
            "must not emit broken empty border declarations"
        );
        assert!(
            html.contains("display:block"),
            "@media (max-width: 720px) single-column grids must collapse to display:block"
        );
        assert!(
            !html.contains("grid-template-columns:1fr"),
            "single-column grids must drop grid-template-columns:1fr"
        );
        assert!(
            !html.contains("minmax(0, 1.1fr)"),
            "desktop 2-column hero grid must be overridden by @media (max-width: 720px)"
        );
        assert!(
            !html.contains("clamp(") && !html.contains("vw"),
            "raw clamp()/vw units must resolve against the 680px email viewport"
        );
        assert!(
            html.contains("rgba(82, 60, 20, 0.12)"),
            "CSS Color Level 4 rgb(r g b / a%) must normalize to rgba()"
        );
        assert!(
            html.contains("width:100%") && html.contains("padding:8px 12px"),
            "outer wrapper must use full width with compact horizontal padding"
        );
        assert!(
            !html.contains("max-width:680px"),
            "outer wrapper must not clamp email content to a narrow 680px column"
        );
        assert!(
            !html.starts_with("<div style=\"box-sizing:border-box;padding:3rem 2.5rem"),
            "outer wrapper must not double-pad self-styled documents"
        );

        let eml = assemble_eml(&compiled);
        let mut html_part = String::new();
        let marker =
            "Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n";
        let start = eml.find(marker).expect("html part present") + marker.len();
        let rest = &eml[start..];
        let end = rest.find("\r\n--").expect("html part boundary");
        let b64: String = rest[..end].chars().filter(|c| !c.is_whitespace()).collect();
        html_part.push_str(
            std::str::from_utf8(&BASE64.decode(b64).expect("valid html b64")).expect("utf8 html"),
        );
        assert!(
            html_part.contains("<meta name=\"color-scheme\" content=\"light\">"),
            ".eml HTML must declare light color-scheme"
        );
    }
}
