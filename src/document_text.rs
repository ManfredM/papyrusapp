//! The text of a document as its author sees it (REQ-PAP-153, DD-098,
//! DET-PAP-134).
//!
//! A referenced library document is exposed to the model as text, not as
//! markup and not as Papyrus's storage envelope. One projection exists, and
//! deliberately only one: `search_files` reports line numbers into it and
//! `file_read` returns lines from it, so two projections would mean two
//! meanings for "line 12" and a model obliged to remember which produced a
//! number.
//!
//! Text rather than markup follows from what the author asked for. It is also
//! what makes matching work at all — a phrase the author reads as one sentence
//! is regularly split across an `<em>` or a `<span>` in the markup and would be
//! unfindable there, while an attribute value the author never sees would match
//! and puzzle everyone.
//!
//! This module is pure and total. It takes a body fragment and returns text; it
//! holds no capability, reads no file, and cannot fail — an unparseable body
//! must still be readable *somehow* rather than making a whole reference refuse.

use std::cell::RefCell;
use std::rc::Rc;

use lol_html::html_content::Element;
use lol_html::{element, rewrite_str, text, RewriteStrSettings};

/// Elements that begin a line of their own. `tr` is here and `td`/`th` are not:
/// a table row reads far better as one line with tab-separated cells than as
/// one line per cell, and it keeps a row's cells quotable together.
const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "canvas",
    "caption",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "tfoot",
    "thead",
    "tr",
    "ul",
];

/// The character references documents actually carry. Deliberately a table
/// rather than a dependency: the full HTML5 named-reference set is some two
/// thousand entries serving a decoding job this needs a few dozen of, and
/// adding a crate to the shipped graph would demand the vetting DD-095
/// documents for a far larger benefit.
const NAMED_REFERENCES: &[(&str, char)] = &[
    ("amp", '&'),
    ("lt", '<'),
    ("gt", '>'),
    ("quot", '"'),
    ("apos", '\''),
    ("nbsp", '\u{a0}'),
    ("ensp", '\u{2002}'),
    ("emsp", '\u{2003}'),
    ("thinsp", '\u{2009}'),
    ("shy", '\u{ad}'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("hellip", '…'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("sbquo", '‚'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("bdquo", '„'),
    ("laquo", '«'),
    ("raquo", '»'),
    ("lsaquo", '‹'),
    ("rsaquo", '›'),
    ("bull", '•'),
    ("middot", '·'),
    ("dagger", '†'),
    ("Dagger", '‡'),
    ("sect", '§'),
    ("para", '¶'),
    ("permil", '‰'),
    ("prime", '′'),
    ("Prime", '″'),
    ("times", '×'),
    ("divide", '÷'),
    ("minus", '−'),
    ("plusmn", '±'),
    ("ne", '≠'),
    ("le", '≤'),
    ("ge", '≥'),
    ("deg", '°'),
    ("micro", 'µ'),
    ("sup2", '²'),
    ("sup3", '³'),
    ("frac12", '½'),
    ("frac14", '¼'),
    ("frac34", '¾'),
    ("copy", '©'),
    ("reg", '®'),
    ("trade", '™'),
    ("euro", '€'),
    ("pound", '£'),
    ("yen", '¥'),
    ("cent", '¢'),
    ("curren", '¤'),
    ("larr", '←'),
    ("rarr", '→'),
    ("harr", '↔'),
    ("uarr", '↑'),
    ("darr", '↓'),
    ("check", '✓'),
];

/// The longest name above, plus `#x` and its digits — the window a `&` is
/// allowed to look ahead in before it is decided to be a literal ampersand.
const MAX_REFERENCE_LEN: usize = 10;

/// The author's text, one line per block element.
///
/// Deterministic and total: a body lol_html cannot parse yields whatever text
/// was recovered rather than an error, because a reference that refuses because
/// of a stray tag is worse than one that reads slightly less.
pub fn body_text(body_html: &str) -> String {
    let state = Rc::new(RefCell::new(Projection::default()));
    let for_elements = state.clone();
    let for_text = state.clone();
    let _ = rewrite_str(
        body_html,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let tag = el.tag_name().to_ascii_lowercase();
                let mut projection = for_elements.borrow_mut();
                match tag.as_str() {
                    // A script or a stylesheet is text to the parser and is not
                    // the document to its author. Its whole subtree is dropped.
                    "script" | "style" => {
                        projection.skip_depth += 1;
                        let closing = for_elements.clone();
                        let _ = el.on_end_tag(Box::new(move |_| {
                            closing.borrow_mut().skip_depth -= 1;
                            Ok(())
                        }));
                    }
                    "br" => projection.newline(),
                    "td" | "th" => projection.cell_break(),
                    "pre" => {
                        projection.newline();
                        projection.pre_depth += 1;
                        let closing = for_elements.clone();
                        let _ = el.on_end_tag(Box::new(move |_| {
                            let mut projection = closing.borrow_mut();
                            projection.pre_depth -= 1;
                            projection.newline();
                            Ok(())
                        }));
                    }
                    other if BLOCK_TAGS.contains(&other) => {
                        projection.newline();
                        let closing = for_elements.clone();
                        let _ = el.on_end_tag(Box::new(move |_| {
                            closing.borrow_mut().newline();
                            Ok(())
                        }));
                    }
                    _ => {}
                }
                Ok(())
            }))
            .append_element_content_handler(text!("*", move |chunk| {
                for_text.borrow_mut().push_text(chunk.as_str());
                Ok(())
            })),
    );
    let projection = Rc::try_unwrap(state)
        .map(RefCell::into_inner)
        .unwrap_or_else(|shared| shared.borrow().clone());
    projection.finish()
}

#[derive(Default, Clone)]
struct Projection {
    out: String,
    skip_depth: usize,
    pre_depth: usize,
}

impl Projection {
    /// True while nothing has been written to the line being built, which is
    /// what keeps a leading space or a stray separator off the front of a line.
    fn line_is_empty(&self) -> bool {
        self.out.is_empty() || self.out.ends_with('\n')
    }

    fn newline(&mut self) {
        if !self.line_is_empty() {
            self.out.push('\n');
        }
    }

    fn cell_break(&mut self) {
        if !self.line_is_empty() && !self.out.ends_with('\t') {
            self.out.push('\t');
        }
    }

    fn push_text(&mut self, chunk: &str) {
        if self.skip_depth > 0 {
            return;
        }
        let decoded = decode_references(chunk);
        if self.pre_depth > 0 {
            // Inside <pre> the whitespace *is* the content, so it survives —
            // except that a real newline is a line here as everywhere else.
            self.out.push_str(&decoded);
            return;
        }
        for character in decoded.chars() {
            if character.is_whitespace() {
                // One space between words, and never one at the head of a line:
                // collapsing is what makes a line the sentence the author sees
                // rather than the markup's indentation.
                if !self.line_is_empty() && !self.out.ends_with([' ', '\t']) {
                    self.out.push(' ');
                }
            } else {
                self.out.push(character);
            }
        }
    }

    /// Trailing separators are trimmed and blank lines dropped, so that every
    /// line number a search reports names something a read can return.
    fn finish(self) -> String {
        let mut lines = Vec::new();
        for line in self.out.split('\n') {
            let trimmed = line.trim_end_matches([' ', '\t']);
            if !trimmed.is_empty() {
                lines.push(trimmed);
            }
        }
        lines.join("\n")
    }
}

/// Decode character references **once**. Decoding twice is the quiet corruption
/// this has to avoid: an author's literal `&amp;` is written `&amp;amp;`, and a
/// second pass would silently turn it into `&`.
fn decode_references(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let name_end = after
            .char_indices()
            .take_while(|(index, _)| *index <= MAX_REFERENCE_LEN)
            .find(|(_, character)| *character == ';')
            .map(|(index, _)| index);
        match name_end.and_then(|end| resolve_reference(&after[..end]).map(|value| (value, end))) {
            Some((value, end)) => {
                out.push(value);
                rest = &after[end + 1..];
            }
            // An ampersand that begins nothing recognisable is an ampersand.
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// DET-PAP-156 (DD-121): for each element of `body_html` in document order —
/// the same order `tools::outline` walks — the 1-based line of the DD-098 text
/// projection where that element's own text begins, or `None` for an element
/// that begins no line (inline elements, and blocks with no surviving text).
///
/// This is the bridge from a `search_files` hit (a line number *into* the
/// projection) to the element whose markup a `read_element` returns. It runs
/// the projection's own traversal rules over a second walk and never touches
/// [`body_text`], whose output stays byte-identical; UT-PAP-197 asserts the
/// two walks agree line for line.
pub fn block_lines(body_html: &str) -> Vec<Option<usize>> {
    // The same raw projection `body_text` builds, plus one marker per element
    // recording where in the raw text that element began.
    let state = Rc::new(RefCell::new(Projection::default()));
    let markers: Rc<RefCell<Vec<(bool, usize)>>> = Rc::new(RefCell::new(Vec::new()));
    let for_elements = state.clone();
    let for_markers = markers.clone();
    let for_text = state.clone();
    let _ = rewrite_str(
        body_html,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let tag = el.tag_name().to_ascii_lowercase();
                let starts_line = tag == "pre" || tag == "br" || BLOCK_TAGS.contains(&tag.as_str());
                let mut projection = for_elements.borrow_mut();
                match tag.as_str() {
                    "script" | "style" => {
                        projection.skip_depth += 1;
                        let closing = for_elements.clone();
                        let _ = el.on_end_tag(Box::new(move |_| {
                            closing.borrow_mut().skip_depth -= 1;
                            Ok(())
                        }));
                    }
                    "br" => projection.newline(),
                    "td" | "th" => projection.cell_break(),
                    "pre" => {
                        projection.newline();
                        projection.pre_depth += 1;
                        let closing = for_elements.clone();
                        let _ = el.on_end_tag(Box::new(move |_| {
                            let mut projection = closing.borrow_mut();
                            projection.pre_depth -= 1;
                            projection.newline();
                            Ok(())
                        }));
                    }
                    other if BLOCK_TAGS.contains(&other) => {
                        projection.newline();
                        let closing = for_elements.clone();
                        let _ = el.on_end_tag(Box::new(move |_| {
                            closing.borrow_mut().newline();
                            Ok(())
                        }));
                    }
                    _ => {}
                }
                // Recorded after the element's own line break, so the offset
                // is where its text will begin. An empty block reports the
                // line the next text begins on — the nearest navigable truth.
                for_markers
                    .borrow_mut()
                    .push((starts_line, projection.out.len()));
                Ok(())
            }))
            .append_element_content_handler(text!("*", move |chunk| {
                for_text.borrow_mut().push_text(chunk.as_str());
                Ok(())
            })),
    );
    let projection = Rc::try_unwrap(state)
        .map(RefCell::into_inner)
        .unwrap_or_else(|shared| shared.borrow().clone());
    let raw = projection.out;
    let markers = Rc::try_unwrap(markers)
        .map(RefCell::into_inner)
        .unwrap_or_else(|shared| shared.borrow().clone());

    // Map raw offsets to final line numbers: `finish` drops blank lines, so a
    // final line number counts only raw lines that survive. For each raw line
    // record its half-open raw byte range and, when it survives, its number.
    let mut line_of_offset: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut cursor = 0;
    let mut next_line = 1;
    for raw_line in raw.split('\n') {
        let end = cursor + raw_line.len() + 1;
        let survives = !raw_line.trim_end_matches([' ', '\t']).is_empty();
        let number = survives.then(|| {
            let n = next_line;
            next_line += 1;
            n
        });
        line_of_offset.push((cursor, end, number));
        cursor = end;
    }
    markers
        .into_iter()
        .map(|(starts_line, offset)| {
            if !starts_line {
                return None;
            }
            // The element's text begins at the first surviving line whose raw
            // range ends after the marker — a marker inside a dropped (blank)
            // line advances to the next line that actually reads.
            line_of_offset
                .iter()
                .find(|(_, end, number)| *end > offset && number.is_some())
                .and_then(|(_, _, number)| *number)
        })
        .collect()
}

fn resolve_reference(name: &str) -> Option<char> {
    if let Some(digits) = name.strip_prefix('#') {
        let code = match digits.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => digits.parse::<u32>().ok()?,
        };
        return char::from_u32(code);
    }
    NAMED_REFERENCES
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .map(|(_, value)| *value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_become_lines_and_inline_markup_is_joined() {
        let text = body_text(
            "<h1>Quarterly report</h1><p>The <em>quarterly</em> budget is late.</p>\
             <ul><li>First</li><li>Second</li></ul>",
        );
        assert_eq!(
            text,
            "Quarterly report\nThe quarterly budget is late.\nFirst\nSecond"
        );
        // The sentence the author reads is one line, so it is findable.
        assert!(text.contains("The quarterly budget is late."));
    }

    #[test]
    fn scripts_styles_and_attributes_contribute_nothing() {
        let text = body_text(
            "<style>.a { color: red }</style><p class=\"secret-class\" title=\"hidden note\">Visible</p>\
             <script>const secret = 'do not read me';</script>",
        );
        assert_eq!(text, "Visible");
        for absent in ["color", "secret-class", "hidden note", "do not read me"] {
            assert!(
                !text.contains(absent),
                "{absent} leaked into the projection"
            );
        }
    }

    #[test]
    fn a_table_row_is_one_line_with_tab_separated_cells() {
        let text = body_text(
            "<table><tr><th>Region</th><th>Total</th></tr><tr><td>North</td><td>12</td></tr></table>",
        );
        assert_eq!(text, "Region\tTotal\nNorth\t12");
    }

    #[test]
    fn line_breaks_start_lines_and_whitespace_collapses() {
        assert_eq!(body_text("<p>one<br>two</p>"), "one\ntwo");
        assert_eq!(
            body_text("<p>  spread   over\n   several    lines </p>"),
            "spread over several lines"
        );
        // A non-breaking space is whitespace to the reader, so it collapses
        // too — otherwise a phrase carrying one is unfindable by an ordinary
        // query.
        assert_eq!(
            body_text("<p>quarterly&nbsp;budget</p>"),
            "quarterly budget"
        );
    }

    #[test]
    fn preformatted_text_keeps_its_shape() {
        let text = body_text("<p>before</p><pre>fn main() {\n    call();\n}</pre><p>after</p>");
        assert_eq!(text, "before\nfn main() {\n    call();\n}\nafter");
    }

    #[test]
    fn character_references_decode_exactly_once() {
        // `&amp;amp;` is how an author writes a literal `&amp;`. Decoding twice
        // would silently turn their text into `&`.
        assert_eq!(body_text("<p>a &amp; b &amp;amp; c</p>"), "a & b &amp; c");
        assert_eq!(body_text("<p>&#65;&#x42;&hellip;</p>"), "AB…");
        // An ampersand that begins nothing recognisable stays an ampersand.
        assert_eq!(
            body_text("<p>Tom & Jerry &notareference;</p>"),
            "Tom & Jerry &notareference;"
        );
    }

    #[test]
    fn no_line_is_empty_and_an_unparseable_body_still_reads() {
        assert_eq!(body_text("<p></p><div>   </div><p>content</p>"), "content");
        assert_eq!(body_text(""), "");
        assert!(body_text("<p>text<<<>>>").contains("text"));
    }

    /// UT-PAP-197 (traces to DET-PAP-156), bridge leg: `block_lines` agrees
    /// with `body_text`'s own lines for every line-starting element, and the
    /// projection itself is byte-identical to what it produced before the
    /// bridge existed.
    #[test]
    fn ut_pap_197_block_lines_agree_with_the_projection() {
        let body = "<h1>Report</h1><p>The <em>quarterly</em> budget is late.</p>\
             <ul><li>First</li><li>Second</li></ul>\
             <table><tr><td>North</td><td>12</td></tr></table>\
             <style>.hidden { color: red }</style>\
             <p></p><p>After the blank.</p>";
        // The pinned projection — byte-identical is the REQ-PAP-171 invariant.
        let text = body_text(body);
        assert_eq!(
            text,
            "Report\nThe quarterly budget is late.\nFirst\nSecond\nNorth\t12\nAfter the blank."
        );
        let lines: Vec<&str> = text.split('\n').collect();

        // One entry per element, in the same document order outline walks.
        let mapped = block_lines(body);
        let tags = [
            "h1", "p", "em", "ul", "li", "li", "table", "tr", "td", "td", "style", "p", "p",
        ];
        assert_eq!(mapped.len(), tags.len(), "one entry per element");

        let expect = |index: usize, line: usize, starts_with: &str| {
            let n = mapped[index].unwrap_or_else(|| panic!("<{}> has no line", tags[index]));
            assert_eq!(n, line, "<{}> maps to the wrong line", tags[index]);
            assert!(
                lines[n - 1].starts_with(starts_with),
                "<{}> maps to line {n} ({:?}), expected it to start with {starts_with:?}",
                tags[index],
                lines[n - 1]
            );
        };
        expect(0, 1, "Report");
        expect(1, 2, "The quarterly");
        assert_eq!(mapped[2], None, "an inline <em> begins no line");
        expect(4, 3, "First");
        expect(5, 4, "Second");
        expect(7, 5, "North"); // the <tr> is the row's one line
        assert_eq!(mapped[8], None, "a <td> begins no line of its own");
        // The empty <p> reports the nearest navigable truth: the next text.
        expect(11, 6, "After the blank.");
        expect(12, 6, "After the blank.");

        // <pre> and <br> start lines too.
        let body = "<p>one<br>two</p><pre>a\nb</pre>";
        let text = body_text(body);
        assert_eq!(text, "one\ntwo\na\nb");
        let mapped = block_lines(body);
        // Elements: p, br, pre.
        assert_eq!(mapped[0], Some(1));
        assert_eq!(mapped[1], Some(2), "<br> begins the line after it");
        assert_eq!(mapped[2], Some(3));
    }
}
