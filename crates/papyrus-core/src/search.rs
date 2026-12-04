//! Portable BM25 lexical search index (REQ-PAP-442, DET-PAP-460).
//! Uses `bm25` with `default-features = false` so `wasm32-unknown-unknown`
//! never pulls `cached` / `getrandom/wasm_js` / `wasm-bindgen`.

use std::collections::BTreeMap;

use bm25::{SearchEngine, SearchEngineBuilder, Tokenizer};
use serde::{Deserialize, Serialize};

/// Per-document plain-text search index payload stored encrypted at `doc/<slot>/search`
/// so clients can index the whole library in the background without hydrating full bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSearchRecord {
    pub schema: u32,
    pub id: String,
    pub title: String,
    pub text: String,
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

fn decode_entity(entity: &str) -> Option<&'static str> {
    match entity {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" | "#39" => Some("'"),
        "nbsp" => Some(" "),
        _ => None,
    }
}

/// Extract searchable plain text from an HTML document body, removing `<script>`,
/// `<style>`, and `<svg>` blocks plus HTML markup while collapsing whitespace.
pub fn extract_searchable_text(html: &str) -> String {
    let mut cleaned = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        cleaned.push_str(&rest[..open]);
        let after_lt = &rest[open + 1..];
        let trimmed = after_lt.trim_start();
        let lower_prefix: String = trimmed
            .chars()
            .take(7)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let mut skipped_block = false;
        for tag in ["script", "style", "svg"] {
            if let Some(after_tag) = lower_prefix.strip_prefix(tag) {
                let boundary = after_tag
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/');
                if boundary {
                    let close_tag = format!("</{tag}>");
                    if let Some(tag_end) = after_lt.find('>') {
                        let inner = &after_lt[tag_end + 1..];
                        if let Some(close_idx) = find_ascii_case_insensitive(inner, &close_tag) {
                            rest = &inner[close_idx + close_tag.len()..];
                        } else {
                            rest = "";
                        }
                    } else {
                        rest = "";
                    }
                    cleaned.push(' ');
                    skipped_block = true;
                    break;
                }
            }
        }
        if skipped_block {
            continue;
        }
        if let Some(gt) = after_lt.find('>') {
            cleaned.push(' ');
            rest = &after_lt[gt + 1..];
        } else {
            rest = "";
            break;
        }
    }
    cleaned.push_str(rest);

    let mut decoded = String::with_capacity(cleaned.len());
    let mut idx = 0;
    let bytes = cleaned.as_bytes();
    while idx < bytes.len() {
        if bytes[idx] == b'&' {
            if let Some(rel_semi) = cleaned[idx + 1..].find(';') {
                if rel_semi > 0 && rel_semi <= 12 {
                    let ent = &cleaned[idx + 1..idx + 1 + rel_semi];
                    if let Some(rep) = decode_entity(ent) {
                        decoded.push_str(rep);
                        idx += 2 + rel_semi;
                        continue;
                    }
                    if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X")) {
                        if let Ok(cp) = u32::from_str_radix(hex, 16) {
                            if let Some(ch) = char::from_u32(cp) {
                                decoded.push(ch);
                                idx += 2 + rel_semi;
                                continue;
                            }
                        }
                    } else if let Some(dec) = ent.strip_prefix('#') {
                        if let Ok(cp) = dec.parse::<u32>() {
                            if let Some(ch) = char::from_u32(cp) {
                                decoded.push(ch);
                                idx += 2 + rel_semi;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        let ch = cleaned[idx..].chars().next().unwrap();
        decoded.push(ch);
        idx += ch.len_utf8();
    }

    let mut out = String::with_capacity(decoded.len());
    for word in decoded.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Build a canonical `DocSearchRecord` for encrypted `doc/<slot>/search` sync storage.
pub fn build_doc_search_record(doc_id: &str, title: &str, body_html: &str) -> DocSearchRecord {
    DocSearchRecord {
        schema: 1,
        id: doc_id.to_string(),
        title: title.to_string(),
        text: extract_searchable_text(body_html),
    }
}

#[derive(Clone, Default)]
pub struct CoreTokenizer;

impl Tokenizer for CoreTokenizer {
    fn tokenize(&self, input_text: &str) -> Vec<String> {
        input_text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_ascii_lowercase())
            .collect()
    }
}

/// Instance-scoped in-memory lexical index over document IDs and plain text.
/// Zero process-wide statics so concurrent libraries/identities stay isolated.
pub struct LexicalIndex {
    corpus: BTreeMap<String, String>,
    engine: SearchEngine<String, u32, CoreTokenizer>,
}

impl Default for LexicalIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl LexicalIndex {
    pub fn new() -> Self {
        let corpus = BTreeMap::new();
        let engine = Self::rebuild(&corpus);
        Self { corpus, engine }
    }

    fn rebuild(corpus: &BTreeMap<String, String>) -> SearchEngine<String, u32, CoreTokenizer> {
        SearchEngineBuilder::<String, u32, CoreTokenizer>::with_tokenizer_and_documents(
            CoreTokenizer,
            corpus
                .iter()
                .map(|(id, text)| bm25::Document::new(id.clone(), text.clone())),
        )
        .build()
    }

    pub fn upsert(&mut self, doc_id: impl Into<String>, text: impl Into<String>) {
        self.corpus.insert(doc_id.into(), text.into());
        self.engine = Self::rebuild(&self.corpus);
    }

    pub fn remove(&mut self, doc_id: &str) -> bool {
        let removed = self.corpus.remove(doc_id).is_some();
        if removed {
            self.engine = Self::rebuild(&self.corpus);
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.corpus.len()
    }

    pub fn is_empty(&self) -> bool {
        self.corpus.is_empty()
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<(String, f32)> {
        if limit == 0 || self.corpus.is_empty() {
            return Vec::new();
        }
        self.engine
            .search(query, limit)
            .into_iter()
            .map(|hit| (hit.document.id, hit.score))
            .collect()
    }
}
