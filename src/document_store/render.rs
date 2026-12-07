//! Standalone and received-document rendering projections.

use crate::library_fs as fs;
use std::path::Path;

use crate::store::{valid_id, DocumentMeta, StoreError, BODY_CLOSE, BODY_OPEN};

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

/// The self-styled marker (DD-029) and the design cascade-layer name — kept in
/// sync with `SELF_STYLED_MARK` / `DESIGN_LAYER` in static/document-style.js, since the
/// editor and this standalone renderer must agree for on-screen/on-disk parity.
const IMPORTED_MARK: &str = "data-papyrus-imported";
const DESIGN_LAYER: &str = "papyrus-design";
/// Body-layout neutraliser for a self-styled document (issue #25) — kept in sync
/// with `SELF_STYLED_RESET` in static/document-style.js. Unlayered (beats the layered
/// design caps) and zero-specificity via `:where()` (so the imported styling's
/// own body rules still win). Emitted after the `@layer` block for a self-styled
/// document so the standalone/shared/printed copy fills the width like the editor.
const SELF_STYLED_RESET: &str = ":where([data-papyrus-body]){max-width:none;margin:0;padding:0}";

/// A document is self-styled only if it carries a `<style>` element whose
/// opening tag has the imported marker as an attribute — not merely the marker
/// text somewhere in the body (a code sample, help text), which a plain
/// `contains` would misclassify and then wrongly layer the design.
/// Public since DET-PAP-157: `apply_design`'s refusal on a self-styled
/// document (DD-123) is decided by the same predicate the renderer layers by,
/// so the refusal and the rendering can never disagree.
pub fn is_self_styled(body_html: &str) -> bool {
    body_html.match_indices("<style").any(|(i, _)| {
        body_html[i..]
            .find('>')
            .map(|end| body_html[i..i + end].contains(IMPORTED_MARK))
            .unwrap_or(false)
    })
}

/// Wrap the design CSS in a cascade layer so a self-styled document's own
/// (unlayered) styles win. `@charset` and top-level `@import` are illegal inside
/// an `@layer` block, so any leading ones are hoisted out ahead of the wrapper.
fn layer_wrap(design_css: &str) -> String {
    let mut rest = design_css;
    let mut lead = String::new();
    loop {
        let trimmed = rest.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("@charset") || lower.starts_with("@import") {
            if let Some(semi) = trimmed.find(';') {
                lead.push_str(&rest[..rest.len() - trimmed.len()]); // skipped whitespace
                lead.push_str(&trimmed[..=semi]);
                rest = &trimmed[semi + 1..];
                continue;
            }
        }
        break;
    }
    format!("{lead}@layer {DESIGN_LAYER} {{\n{rest}\n}}")
}

/// Standalone document assembly (DD-003, REQ-PAP-007). The body bytes are
/// embedded verbatim — no parsing, no sanitizing (REQ-PAP-009).
pub(crate) fn render_standalone(meta: &DocumentMeta, body_html: &str, design_css: &str) -> String {
    // DD-029: a self-styled imported document carries its own `<style>` in the
    // body (marked). Wrap the design CSS in a cascade layer for such a document
    // so the unlayered imported rules win over the design regardless of selector
    // specificity — the imported look wins in the standalone file (and the shared
    // copy derived from it), matching the editor. Normal documents (and an empty
    // design) keep the design unlayered — byte-identical to before.
    // issue #25: for a self-styled document also emit the unlayered body-layout
    // reset after the layer, so the standalone copy fills the width in a plain
    // browser the way the editor canvas does.
    let css_block = if is_self_styled(body_html) && !design_css.trim().is_empty() {
        format!("{}\n{SELF_STYLED_RESET}", layer_wrap(design_css))
    } else {
        design_css.to_string()
    };
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<style data-papyrus-design=\"{design}\">\n{css}\n</style>\n</head>\n{open}{body}{close}\n</html>\n",
        title = html_escape(&meta.title),
        design = html_attr_escape(&meta.design),
        css = css_block,
        open = BODY_OPEN,
        body = body_html,
        close = BODY_CLOSE,
    )
}

/// Lossless body extraction: everything between the generated marker and the
/// last `</body>` (so `</body>` inside scripts/strings survives).
pub(crate) fn extract_body(standalone: &str) -> Result<&str, StoreError> {
    let start = standalone
        .find(BODY_OPEN)
        .ok_or_else(|| StoreError::Corrupt("missing papyrus body marker".into()))?
        + BODY_OPEN.len();
    let end = standalone
        .rfind(BODY_CLOSE)
        .ok_or_else(|| StoreError::Corrupt("missing closing body tag".into()))?;
    if end < start {
        return Err(StoreError::Corrupt("malformed body markers".into()));
    }
    Ok(&standalone[start..end])
}

/// One document's stored metadata and body, read straight from a documents
/// root (REQ-PAP-153, DET-PAP-134).
///
/// A free function rather than a `DocumentStore` method because the caller is
/// the chat-source store, which holds the root but not the document store. That
/// is also where the identity boundary lives: the root it passes is the *active
/// identity's* `documents` directory, the only one it was ever given, so there
/// is no expression on this path that could reach another identity's library.
/// `valid_id` refuses anything but a minted id, so nothing traversable can be
/// joined here.
pub fn read_document_metadata_at(root: &Path, id: &str) -> Result<DocumentMeta, StoreError> {
    // REQ-PAP-346 / DET-PAP-341: a label is a metadata read, not a payload read.
    if !valid_id(id) {
        return Err(StoreError::InvalidId);
    }
    let meta_path = root.join(id).join("meta.json");
    if !fs::exists(&meta_path)? {
        return Err(StoreError::NotFound);
    }
    serde_json::from_str(&fs::read_to_string(&meta_path)?)
        .map_err(|error| StoreError::Corrupt(format!("unreadable metadata for '{id}': {error}")))
}

pub fn read_document_at(root: &Path, id: &str) -> Result<(DocumentMeta, String), StoreError> {
    let meta = read_document_metadata_at(root, id)?;
    let standalone = fs::read_to_string(root.join(id).join("document.html"))?;
    let body = extract_body(&standalone)?.to_string();
    Ok((meta, body))
}

pub(crate) fn received_body(canonical: &str) -> String {
    if let Ok(body) = extract_body(canonical) {
        return body.to_string();
    }
    let Some(body_at) = canonical.find("<body") else {
        return canonical.to_string();
    };
    let Some(open_rel) = canonical[body_at..].find('>') else {
        return canonical.to_string();
    };
    let start = body_at + open_rel + 1;
    canonical[start..]
        .rfind(BODY_CLOSE)
        .map(|end| canonical[start..start + end].to_string())
        .unwrap_or_else(|| canonical[start..].to_string())
}

pub(crate) fn received_title(canonical: &str) -> Option<String> {
    let start = canonical.find("<title>")? + "<title>".len();
    let end = canonical[start..].find("</title>")? + start;
    let title = canonical[start..end].trim();
    (!title.is_empty()).then(|| title.to_string())
}
