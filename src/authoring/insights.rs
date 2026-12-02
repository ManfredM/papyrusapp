//! Identity-local, edit-volume-driven OpenAI document insight sidecars.

use lol_html::html_content::Element;
use lol_html::{element, rewrite_str, text, RewriteStrSettings};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

pub const MAX_VISIBLE_BYTES: usize = 24_000;
pub const MAX_MAP_BYTES: usize = 32 * 1024;
pub const MAX_RELEVANT_BYTES: usize = 24 * 1024;
const MAX_MAP_ITEMS: usize = 192;
const MAX_RELEVANT_ITEMS: usize = 8;
const MAX_EXACT_ELEMENT_BYTES: usize = 6 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Structure {
    pub sections: u32,
    pub tables: u32,
    pub lists: u32,
    pub media: u32,
    pub controls: u32,
    pub styles: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentInsight {
    pub baseline_hash: String,
    #[serde(default)]
    pub last_observed_body_hash: String,
    pub baseline_visible_text: String,
    #[serde(default)]
    pub last_observed_visible_text: String,
    pub summary: String,
    pub kind: String,
    pub structural_complexity: String,
    pub likely_operations: Vec<String>,
    pub structure: Structure,
    pub accumulated_edit_bytes: usize,
    pub refresh_threshold_bytes: usize,
    pub model: String,
    pub created_at: String,
    pub usage: Option<InsightUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentContextPacket {
    pub revision: String,
    pub insight: Option<serde_json::Value>,
    pub composition: DocumentComposition,
    pub map: Vec<DocumentMapItem>,
    pub relevant_passages: Vec<RelevantPassage>,
    pub coverage: DocumentCoverage,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DocumentComposition {
    pub html_bytes: usize,
    pub visible_text_bytes: usize,
    pub javascript_elements: usize,
    pub javascript_bytes: usize,
    pub document_state_elements: usize,
    pub document_state_bytes: usize,
    pub style_elements: usize,
    pub style_bytes: usize,
    pub data_uri_count: usize,
    pub data_uri_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentMapItem {
    pub id: String,
    pub tag: String,
    pub depth: usize,
    pub heading_path: Vec<String>,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RelevantPassage {
    pub id: String,
    pub tag: String,
    pub reason: String,
    pub html: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentCoverage {
    pub total_elements: usize,
    pub represented_elements: usize,
    pub omitted_elements: usize,
    pub partial: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub total: Option<u64>,
    pub cached: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsightDraft {
    pub summary: String,
    pub kind: String,
    pub structural_complexity: String,
    pub likely_operations: Vec<String>,
    pub usage: Option<InsightUsage>,
}

pub fn extract(html: &str) -> (String, Structure) {
    let lower = html.to_ascii_lowercase();
    let count = |names: &[&str]| -> u32 {
        names
            .iter()
            .map(|name| lower.matches(&format!("<{name}")).count() as u32)
            .sum()
    };
    let structure = Structure {
        sections: count(&["section", "article", "h1", "h2", "h3", "h4", "h5", "h6"]),
        tables: count(&["table"]),
        lists: count(&["ul", "ol"]),
        media: count(&["img", "video", "audio", "svg", "canvas"]),
        controls: count(&["input", "button", "select", "textarea"]),
        styles: count(&["style"]),
    };
    // Reuse the canonical author-visible projection: scripts, styles and
    // storage-only state are not insight input merely because an HTML parser
    // classifies their bytes as text.
    let mut compact = crate::document_text::body_text(html)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if compact.len() > MAX_VISIBLE_BYTES {
        let mut end = MAX_VISIBLE_BYTES;
        while !compact.is_char_boundary(end) {
            end -= 1;
        }
        compact.truncate(end);
    }
    (compact, structure)
}

/// Build local revision-bound document memory for provider task routing.
/// The complete tree participates in selection even when its rendered text is
/// larger than the insight preparation limit.
pub fn context_packet(html: &str, instruction: &str, insight: Option<&str>) -> String {
    let composition = document_composition(html);
    let annotated = crate::tools::annotate(html);
    let embedded_hints = embedded_element_hints(&annotated);
    let outline = crate::tools::outline(&annotated);
    let heading_paths = heading_paths(&outline);
    let scores = outline
        .iter()
        .enumerate()
        .map(|(index, item)| {
            relevance_score(
                instruction,
                &item.id,
                &format!("{} {}", heading_paths[index].join(" "), item.preview),
            )
        })
        .collect::<Vec<_>>();
    let selected = select_map_indices(&outline, &scores);
    let orientation = orientation_indices(&outline)
        .into_iter()
        .collect::<BTreeSet<_>>();
    let mut priority = orientation.iter().copied().collect::<Vec<_>>();
    priority.extend(
        selected
            .into_iter()
            .filter(|index| !orientation.contains(index)),
    );
    let mut chosen_map = Vec::new();
    let mut map_bytes = 0usize;
    for index in priority {
        let item = &outline[index];
        let projected = DocumentMapItem {
            id: item.id.clone(),
            tag: item.tag.clone(),
            depth: item.depth,
            heading_path: heading_paths[index].clone(),
            preview: if let Some(code_hint) = embedded_hints.code.get(&item.id) {
                match embedded_hints.data.get(&item.id) {
                    Some(data_hint) => format!("{code_hint} {data_hint}"),
                    None => code_hint.clone(),
                }
            } else if matches!(item.tag.as_str(), "script" | "style") {
                let code_hint = "[embedded code; use read_element for exact content]";
                match embedded_hints.data.get(&item.id) {
                    Some(data_hint) => format!("{code_hint} {data_hint}"),
                    None => code_hint.into(),
                }
            } else if let Some(data_hint) = embedded_hints.data.get(&item.id) {
                if item.preview.is_empty() {
                    data_hint.clone()
                } else {
                    format!("{} {data_hint}", item.preview)
                }
            } else {
                item.preview.clone()
            },
        };
        let bytes = serde_json::to_vec(&projected).map_or(0, |value| value.len());
        if map_bytes.saturating_add(bytes) > MAX_MAP_BYTES {
            continue;
        }
        map_bytes += bytes;
        chosen_map.push((index, projected));
    }
    chosen_map.sort_by_key(|(index, _)| *index);
    let map = chosen_map
        .into_iter()
        .map(|(_, item)| item)
        .collect::<Vec<_>>();

    let mut candidates = (0..outline.len())
        .filter(|index| {
            !outline[*index].preview.is_empty()
                && passage_eligible(&outline[*index], &embedded_hints)
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|index| (std::cmp::Reverse(scores[*index]), *index));
    if candidates.iter().all(|index| scores[*index] == 0) {
        candidates = orientation_indices(&outline)
            .into_iter()
            .filter(|index| passage_eligible(&outline[*index], &embedded_hints))
            .collect();
    }
    let mut relevant_passages = Vec::new();
    let mut relevant_bytes = 0usize;
    for index in candidates {
        if relevant_passages.len() == MAX_RELEVANT_ITEMS {
            break;
        }
        let item = &outline[index];
        let Ok(exact) = crate::tools::read_element(&annotated, &item.id) else {
            continue;
        };
        if exact.len() > MAX_EXACT_ELEMENT_BYTES {
            continue;
        }
        let passage = RelevantPassage {
            id: item.id.clone(),
            tag: item.tag.clone(),
            reason: if scores[index] > 0 {
                "instruction_match".into()
            } else {
                "document_orientation".into()
            },
            html: exact,
        };
        let bytes = serde_json::to_vec(&passage).map_or(0, |value| value.len());
        if relevant_bytes.saturating_add(bytes) > MAX_RELEVANT_BYTES {
            continue;
        }
        relevant_bytes += bytes;
        relevant_passages.push(passage);
    }
    let total = outline.len();
    let represented = map.len();
    let parsed_insight = insight
        .and_then(|value| serde_json::from_str(value).ok())
        .or_else(|| insight.map(|value| serde_json::Value::String(value.to_string())));
    serde_json::to_string(&DocumentContextPacket {
        revision: crate::ledger::content_hash(html.as_bytes()),
        insight: parsed_insight,
        composition,
        map,
        relevant_passages,
        coverage: DocumentCoverage {
            total_elements: total,
            represented_elements: represented,
            omitted_elements: total.saturating_sub(represented),
            partial: represented < total,
        },
    })
    .expect("document context packet is serializable")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmbeddedPayload {
    Javascript,
    DocumentState,
    Style,
}

#[derive(Default)]
struct CompositionPass {
    result: DocumentComposition,
    active: Vec<EmbeddedPayload>,
}

fn document_composition(html: &str) -> DocumentComposition {
    let visible_text_bytes = crate::document_text::body_text(html).len();
    let (data_uri_count, data_uri_bytes) = crate::doc_images::data_uri_stats(html);
    let pass = Rc::new(RefCell::new(CompositionPass {
        result: DocumentComposition {
            html_bytes: html.len(),
            visible_text_bytes,
            data_uri_count,
            data_uri_bytes,
            ..DocumentComposition::default()
        },
        active: Vec::new(),
    }));
    let element_pass = pass.clone();
    let text_pass = pass.clone();
    let _ = rewrite_str(
        html,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let mut pass = element_pass.borrow_mut();
                let payload = match el.tag_name().to_ascii_lowercase().as_str() {
                    "script" if el.get_attribute("src").is_some() => None,
                    "script" if is_javascript_element(el) => {
                        pass.result.javascript_elements += 1;
                        Some(EmbeddedPayload::Javascript)
                    }
                    "script" => {
                        pass.result.document_state_elements += 1;
                        Some(EmbeddedPayload::DocumentState)
                    }
                    "style" => {
                        pass.result.style_elements += 1;
                        Some(EmbeddedPayload::Style)
                    }
                    _ => None,
                };
                if let Some(payload) = payload {
                    pass.active.push(payload);
                    let end_pass = element_pass.clone();
                    let _ = el.on_end_tag(Box::new(move |_| {
                        end_pass.borrow_mut().active.pop();
                        Ok(())
                    }));
                }
                Ok(())
            }))
            .append_element_content_handler(text!("*", move |chunk| {
                let mut pass = text_pass.borrow_mut();
                let bytes = chunk.as_str().len();
                match pass.active.last() {
                    Some(EmbeddedPayload::Javascript) => pass.result.javascript_bytes += bytes,
                    Some(EmbeddedPayload::DocumentState) => {
                        pass.result.document_state_bytes += bytes
                    }
                    Some(EmbeddedPayload::Style) => pass.result.style_bytes += bytes,
                    None => {}
                }
                Ok(())
            })),
    );
    Rc::try_unwrap(pass)
        .map(|pass| pass.into_inner().result)
        .unwrap_or_else(|pass| pass.borrow().result.clone())
}

#[derive(Default, Clone)]
struct EmbeddedHintPass {
    active: Vec<(String, EmbeddedPayload, usize, String)>,
    code: HashMap<String, String>,
    data_stats: HashMap<String, (usize, usize)>,
}

#[derive(Default)]
struct EmbeddedElementHints {
    code: HashMap<String, String>,
    data: HashMap<String, String>,
}

fn add_data_stats(stats: &mut HashMap<String, (usize, usize)>, id: &str, text: &str) {
    let (count, bytes) = crate::doc_images::data_uri_stats(text);
    if count == 0 {
        return;
    }
    let entry = stats.entry(id.to_string()).or_default();
    entry.0 += count;
    entry.1 += bytes;
}

fn embedded_element_hints(annotated: &str) -> EmbeddedElementHints {
    let pass = Rc::new(RefCell::new(EmbeddedHintPass::default()));
    let attribute_pass = pass.clone();
    let element_pass = pass.clone();
    let text_pass = pass.clone();
    let _ = rewrite_str(
        annotated,
        RewriteStrSettings::new()
            .append_element_content_handler(element!("*", move |el: &mut Element| {
                let id = el.get_attribute(crate::tools::PID_ATTR).unwrap_or_default();
                let mut pass = attribute_pass.borrow_mut();
                for attribute in el.attributes() {
                    add_data_stats(&mut pass.data_stats, &id, &attribute.value());
                }
                Ok(())
            }))
            .append_element_content_handler(element!("script, style", move |el: &mut Element| {
                if el.tag_name().eq_ignore_ascii_case("script") && el.get_attribute("src").is_some()
                {
                    return Ok(());
                }
                let kind = if el.tag_name().eq_ignore_ascii_case("style") {
                    EmbeddedPayload::Style
                } else if is_javascript_element(el) {
                    EmbeddedPayload::Javascript
                } else {
                    EmbeddedPayload::DocumentState
                };
                let id = el.get_attribute(crate::tools::PID_ATTR).unwrap_or_default();
                element_pass
                    .borrow_mut()
                    .active
                    .push((id, kind, 0, String::new()));
                let end_pass = element_pass.clone();
                let _ = el.on_end_tag(Box::new(move |_| {
                    let mut pass = end_pass.borrow_mut();
                    if let Some((id, kind, bytes, body)) = pass.active.pop() {
                        pass.code.insert(
                            id.clone(),
                            format!(
                                "[{}: {} bytes; use read_element for exact content]",
                                embedded_kind_name(kind),
                                bytes
                            ),
                        );
                        add_data_stats(&mut pass.data_stats, &id, &body);
                    }
                    Ok(())
                }));
                Ok(())
            }))
            .append_element_content_handler(text!("script, style", move |chunk| {
                if let Some((_, _, bytes, body)) = text_pass.borrow_mut().active.last_mut() {
                    *bytes += chunk.as_str().len();
                    body.push_str(chunk.as_str());
                }
                Ok(())
            })),
    );
    let pass = Rc::try_unwrap(pass)
        .map(|pass| pass.into_inner())
        .unwrap_or_else(|pass| pass.borrow().clone());
    let data = pass
        .data_stats
        .into_iter()
        .map(|(id, (count, bytes))| {
            let noun = if count == 1 { "URI" } else { "URIs" };
            (
                id,
                format!(
                    "[embedded data: {count} {noun}, {bytes} bytes; use read_element for exact attributes/content]"
                ),
            )
        })
        .collect();
    EmbeddedElementHints {
        code: pass.code,
        data,
    }
}

fn embedded_kind_name(kind: EmbeddedPayload) -> &'static str {
    match kind {
        EmbeddedPayload::Javascript => "embedded JavaScript",
        EmbeddedPayload::DocumentState => "embedded document state",
        EmbeddedPayload::Style => "embedded CSS",
    }
}

fn is_javascript_element(element: &Element<'_, '_>) -> bool {
    if element.has_attribute("data-papyrus-state") {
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

/// Input for the background insight call. Unlike the legacy visible-text
/// prefix, this bounded projection samples the complete document hierarchy.
pub fn preparation_projection(html: &str) -> (String, Structure) {
    let (_, structure) = extract(html);
    (context_packet(html, "", None), structure)
}

fn select_map_indices(outline: &[crate::tools::OutlineItem], scores: &[usize]) -> Vec<usize> {
    let mut selected = BTreeSet::new();
    for index in orientation_indices(outline) {
        selected.insert(index);
    }
    let headings = outline
        .iter()
        .enumerate()
        .filter(|(_, item)| is_heading(&item.tag))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    for index in evenly_sample(&headings, MAX_MAP_ITEMS / 2) {
        selected.insert(index);
    }
    let mut ranked = (0..outline.len()).collect::<Vec<_>>();
    ranked.sort_by_key(|index| (std::cmp::Reverse(scores[*index]), *index));
    for index in ranked {
        if selected.len() >= MAX_MAP_ITEMS {
            break;
        }
        if scores[index] > 0 {
            selected.insert(index);
        }
    }
    let all = (0..outline.len()).collect::<Vec<_>>();
    for index in evenly_sample(&all, MAX_MAP_ITEMS.saturating_sub(selected.len())) {
        selected.insert(index);
    }
    selected.into_iter().collect()
}

fn orientation_indices(outline: &[crate::tools::OutlineItem]) -> Vec<usize> {
    let visible = outline
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.preview.is_empty())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if visible.is_empty() {
        return evenly_sample(&(0..outline.len()).collect::<Vec<_>>(), 3);
    }
    let mut indices = vec![
        visible[0],
        visible[visible.len() / 2],
        visible[visible.len() - 1],
    ];
    indices.sort_unstable();
    indices.dedup();
    indices
}

fn evenly_sample(indices: &[usize], limit: usize) -> Vec<usize> {
    if limit == 0 || indices.is_empty() {
        return Vec::new();
    }
    if indices.len() <= limit {
        return indices.to_vec();
    }
    (0..limit)
        .map(|slot| indices[slot * (indices.len() - 1) / (limit - 1).max(1)])
        .collect()
}

fn is_heading(tag: &str) -> bool {
    matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn passage_eligible(
    item: &crate::tools::OutlineItem,
    embedded_hints: &EmbeddedElementHints,
) -> bool {
    !matches!(item.tag.as_str(), "script" | "style") && !embedded_hints.data.contains_key(&item.id)
}

fn heading_paths(outline: &[crate::tools::OutlineItem]) -> Vec<Vec<String>> {
    let mut headings = Vec::<String>::new();
    let mut paths = Vec::with_capacity(outline.len());
    for item in outline {
        if let Some(level) = item
            .tag
            .strip_prefix('h')
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|level| (1..=6).contains(level))
        {
            headings.truncate(level - 1);
            headings.push(item.preview.clone());
        }
        paths.push(headings.clone());
    }
    paths
}

fn relevance_score(instruction: &str, id: &str, preview: &str) -> usize {
    let instruction = instruction.to_lowercase();
    let preview = preview.to_lowercase();
    let mut score = usize::from(instruction.split_whitespace().any(|word| word == id)) * 100;
    for term in instruction
        .split(|character: char| !character.is_alphanumeric())
        .filter(|term| term.chars().count() >= 2)
    {
        if preview.contains(term) {
            score += term.chars().count();
        }
    }
    if !instruction.trim().is_empty() && preview.contains(instruction.trim()) {
        score += 100;
    }
    score
}

pub fn threshold(visible_bytes: usize) -> usize {
    (visible_bytes / 20).clamp(1_024, 16_384)
}

pub fn changed_bytes(before: &str, after: &str) -> usize {
    let positional = before
        .as_bytes()
        .iter()
        .zip(after.as_bytes())
        .filter(|(left, right)| left != right)
        .count();
    positional.saturating_add(before.len().abs_diff(after.len()))
}

pub fn observe(record: &mut DocumentInsight, html: &str) -> bool {
    let (visible, structure) = extract(html);
    let body_hash = crate::ledger::content_hash(html.as_bytes());
    let previous_body_hash = if record.last_observed_body_hash.is_empty() {
        &record.baseline_hash
    } else {
        &record.last_observed_body_hash
    };
    let previous = if record.last_observed_visible_text.is_empty() {
        &record.baseline_visible_text
    } else {
        &record.last_observed_visible_text
    };
    let mut delta = changed_bytes(previous, &visible);
    if delta == 0 && previous_body_hash != &body_hash {
        // The changed content lies outside the bounded legacy drift projection
        // (or is otherwise invisible there). Never keep a stale summary usable.
        delta = record.refresh_threshold_bytes;
    }
    record.accumulated_edit_bytes = record
        .accumulated_edit_bytes
        .saturating_add(delta)
        .min(record.refresh_threshold_bytes);
    if structure != record.structure {
        record.accumulated_edit_bytes = record.refresh_threshold_bytes;
    }
    record.last_observed_visible_text = visible;
    record.last_observed_body_hash = body_hash;
    record.accumulated_edit_bytes >= record.refresh_threshold_bytes
}

pub fn routing_eligible(record: &DocumentInsight) -> bool {
    record.accumulated_edit_bytes < record.refresh_threshold_bytes
}

/// The only document-derived value an Automatic classifier may receive.
/// Baseline text, hashes, usage and drift bookkeeping remain local.
pub fn routing_payload(record: &DocumentInsight) -> Option<String> {
    routing_eligible(record).then(|| {
        serde_json::json!({
            "summary": record.summary,
            "kind": record.kind,
            "structural_complexity": record.structural_complexity,
            "likely_operations": record.likely_operations,
        })
        .to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(text: &str) -> DocumentInsight {
        let html = format!("<p>{text}</p>");
        let (visible, structure) = extract(&html);
        DocumentInsight {
            baseline_hash: crate::ledger::content_hash(html.as_bytes()),
            last_observed_body_hash: crate::ledger::content_hash(html.as_bytes()),
            baseline_visible_text: visible.clone(),
            last_observed_visible_text: visible.clone(),
            summary: "summary".into(),
            kind: "document".into(),
            structural_complexity: "simple".into(),
            likely_operations: vec!["edit".into()],
            structure,
            accumulated_edit_bytes: 0,
            refresh_threshold_bytes: threshold(visible.len()),
            model: "gpt-5.6-luna".into(),
            created_at: "now".into(),
            usage: None,
        }
    }

    /// CONFORMANCE: REQ-PAP-196 / UT-PAP-224
    /// COUNTEREXAMPLE: An untouched clock triggers work, tiny edits are lost
    /// instead of accumulated, or structural drift remains routing-eligible.
    #[test]
    fn ut_pap_224_refresh_is_driven_by_accumulated_edit_volume() {
        assert_eq!(threshold(0), 1_024);
        assert_eq!(threshold(20_480), 1_024);
        assert_eq!(threshold(1_000_000), 16_384);

        let mut insight = record(&"a".repeat(30_000));
        let unchanged = format!("<p>{}</p>", "a".repeat(30_000));
        assert!(!observe(&mut insight, &unchanged));
        assert_eq!(
            insight.accumulated_edit_bytes, 0,
            "time alone adds no drift"
        );

        let mut chars = vec!['a'; 30_000];
        for index in 0..insight.refresh_threshold_bytes {
            chars[index] = 'b';
            let edited = format!("<p>{}</p>", chars.iter().collect::<String>());
            if observe(&mut insight, &edited) {
                break;
            }
        }
        assert_eq!(
            insight.accumulated_edit_bytes,
            insight.refresh_threshold_bytes
        );
        assert!(!routing_eligible(&insight));

        let mut structural = record("short");
        assert!(observe(&mut structural, "<p>short</p><table></table>"));
        assert!(!routing_eligible(&structural));
    }

    #[test]
    fn ut_pap_224_extraction_is_bounded_and_sidecar_only() {
        let html = format!(
            "<section><style>x</style><p>{}</p></section>",
            "é".repeat(30_000)
        );
        let (visible, structure) = extract(&html);
        assert!(visible.len() <= MAX_VISIBLE_BYTES);
        assert!(visible.is_char_boundary(visible.len()));
        assert_eq!(structure.sections, 1);
        assert_eq!(structure.styles, 1);
        assert!(!visible.contains("<style>"));
        assert!(
            !visible.contains('x'),
            "stylesheet text is not author-visible"
        );

        let insight = record("Distinctive baseline that must stay local");
        let payload = routing_payload(&insight).expect("fresh insight routes");
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        // CONFORMANCE: REQ-PAP-196 / UT-PAP-224
        // COUNTEREXAMPLE: The classifier-facing insight is empty, omits a
        // documented field, or leaks baseline/hash/usage bookkeeping.
        assert_eq!(value["summary"], "summary");
        assert_eq!(value["kind"], "document");
        assert_eq!(value["structural_complexity"], "simple");
        assert_eq!(value["likely_operations"], serde_json::json!(["edit"]));
        assert_eq!(value.as_object().unwrap().len(), 4);
        assert!(!payload.contains("Distinctive baseline"));
        assert!(!payload.contains("baseline_hash"));
        assert!(!payload.contains("usage"));
    }

    /// CONFORMANCE: REQ-PAP-196 / UT-PAP-224
    /// COUNTEREXAMPLE: A document beyond the former 24 KiB prefix omits its
    /// ending from both orientation and relevant exact passages, lies about
    /// coverage, or a late-only edit leaves the old insight routing-eligible.
    #[test]
    fn ut_pap_224_large_document_packet_covers_and_retrieves_late_content() {
        let mut body = String::from("<h1>Beginning marker</h1><p>Opening context</p>");
        for index in 0..420 {
            body.push_str(&format!(
                "<p>Filler section {index}: {}</p>",
                "multilingual document context ".repeat(4)
            ));
        }
        body.push_str("<h2>Late appendix</h2><p>late-marker exact passage at the document end</p>");
        assert!(body.len() > MAX_VISIBLE_BYTES);

        let packet: serde_json::Value =
            serde_json::from_str(&context_packet(&body, "Revise the Late appendix", None)).unwrap();
        assert_eq!(
            packet["revision"],
            crate::ledger::content_hash(body.as_bytes())
        );
        let coverage = &packet["coverage"];
        let total = coverage["total_elements"].as_u64().unwrap();
        let represented = coverage["represented_elements"].as_u64().unwrap();
        let omitted = coverage["omitted_elements"].as_u64().unwrap();
        assert_eq!(represented + omitted, total);
        assert_eq!(coverage["partial"], true);
        let map = packet["map"].as_array().unwrap();
        let rendered_map = serde_json::to_string(map).unwrap();
        assert!(rendered_map.contains("Beginning marker"));
        assert!(map.iter().any(|item| {
            let preview = item["preview"].as_str().unwrap_or_default();
            (150..270).any(|index| preview.contains(&format!("Filler section {index}")))
        }));
        assert!(rendered_map.contains("Late appendix") || rendered_map.contains("late-marker"));
        let relevant = packet["relevant_passages"].as_array().unwrap();
        let late = relevant
            .iter()
            .find(|passage| {
                passage["html"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("late-marker")
            })
            .expect("the instruction-matched late passage is supplied exactly");
        assert_eq!(late["reason"], "instruction_match");
        assert!(late["html"].as_str().unwrap().ends_with("</p>"));

        let (visible, structure) = extract(&body);
        let body_hash = crate::ledger::content_hash(body.as_bytes());
        let mut insight = DocumentInsight {
            baseline_hash: body_hash.clone(),
            last_observed_body_hash: body_hash,
            baseline_visible_text: visible.clone(),
            last_observed_visible_text: visible,
            summary: "old summary".into(),
            kind: "text".into(),
            structural_complexity: "complex".into(),
            likely_operations: vec!["edit".into()],
            structure,
            accumulated_edit_bytes: 0,
            refresh_threshold_bytes: threshold(MAX_VISIBLE_BYTES),
            model: "gpt-5.6-luna".into(),
            created_at: "now".into(),
            usage: None,
        };
        let edited = body.replace("late-marker exact", "late-marker revised");
        assert!(observe(&mut insight, &edited));
        assert!(!routing_eligible(&insight));
    }

    /// CONFORMANCE: REQ-PAP-196 / UT-PAP-224
    /// COUNTEREXAMPLE: OpenAI receives aggregate data-URI weight without the
    /// containing element ids, combined CSS/data facts are lost, an external-
    /// script category appears, or hidden payload text leaks automatically.
    #[test]
    fn ut_pap_224_context_reports_embedded_weight_without_payloads() {
        let javascript_a = "const hiddenJavascriptAlpha = 17;";
        let data_f = "data:text/plain;base64,SlM=";
        let javascript_b = format!("window.hiddenJavascriptBeta = '✓'; const icon='{data_f}';");
        let state = r#"{"hiddenStateGamma":true}"#;
        let data_c = "data:image/gif;base64,R0lGODlh";
        let style_a = format!(".hiddenStyleDelta{{background:url({data_c})}}");
        let style_b = ".hiddenStyleEpsilon{display:grid}";
        let data_a = "data:image/png;base64,QUxQSEE=";
        let data_b = "data:application/octet-stream;base64,QkVUQQ==";
        let data_d = "data:image/webp;base64,REVTVEE=";
        let data_e = "data:image/avif;base64,RVBTSUxPTg==";
        // CONFORMANCE: REQ-PAP-196 / UT-PAP-224
        // COUNTEREXAMPLE: A URI total without exact containing-element hints
        // leaves OpenAI unable to locate data without receiving its payload.
        let html = format!(
            "<p>Grüße 世界</p><script>{javascript_a}</script>\
             <script type=\"module\">{javascript_b}</script>\
             <script type=\"application/json\" data-papyrus-state>{state}</script>\
             <style>{style_a}</style><style>{style_b}</style>\
             <i data-first=\"{data_a}\">payload target</i>\
             <source srcset=\"{data_b} 1x, {data_e} 2x\">\
             <div style=\"background:url({data_d})\">inline data target</div>"
        );

        let packet: serde_json::Value =
            serde_json::from_str(&context_packet(&html, "Change payload target", None)).unwrap();
        let composition = packet["composition"].as_object().unwrap();
        assert_eq!(composition.len(), 10, "every and only documented field");
        assert_eq!(composition["html_bytes"], html.len());
        assert_eq!(
            composition["visible_text_bytes"],
            "Grüße 世界 payload target inline data target".len()
        );
        assert_eq!(composition["javascript_elements"], 2);
        assert_eq!(
            composition["javascript_bytes"],
            javascript_a.len() + javascript_b.len()
        );
        assert_eq!(composition["document_state_elements"], 1);
        assert_eq!(composition["document_state_bytes"], state.len());
        assert_eq!(composition["style_elements"], 2);
        assert_eq!(composition["style_bytes"], style_a.len() + style_b.len());
        assert_eq!(composition["data_uri_count"], 6);
        assert_eq!(
            composition["data_uri_bytes"],
            data_a.len() + data_b.len() + data_c.len() + data_d.len() + data_e.len() + data_f.len()
        );
        assert!(!composition.contains_key("external_script_elements"));

        let map = packet["map"].as_array().unwrap();
        let hints = map
            .iter()
            .filter(|item| matches!(item["tag"].as_str(), Some("script" | "style")))
            .collect::<Vec<_>>();
        assert_eq!(hints.len(), 5, "all embedded-code elements remain mapped");
        assert_eq!(hints[0]["id"], "p2");
        assert_eq!(hints[0]["depth"], 0);
        assert_eq!(
            hints[0]["preview"],
            format!(
                "[embedded JavaScript: {} bytes; use read_element for exact content]",
                javascript_a.len()
            )
        );
        assert_eq!(
            hints[1]["preview"],
            format!(
                "[embedded JavaScript: {} bytes; use read_element for exact content] [embedded data: 1 URI, {} bytes; use read_element for exact attributes/content]",
                javascript_b.len(),
                data_f.len()
            )
        );
        assert_eq!(
            hints[2]["preview"],
            format!(
                "[embedded document state: {} bytes; use read_element for exact content]",
                state.len()
            )
        );
        assert_eq!(
            hints[3]["preview"],
            format!(
                "[embedded CSS: {} bytes; use read_element for exact content] [embedded data: 1 URI, {} bytes; use read_element for exact attributes/content]",
                style_a.len(),
                data_c.len()
            )
        );
        assert_eq!(
            hints[4]["preview"],
            format!(
                "[embedded CSS: {} bytes; use read_element for exact content]",
                style_b.len()
            )
        );

        let hint_for = |id: &str| {
            map.iter()
                .find(|item| item["id"] == id)
                .unwrap_or_else(|| panic!("missing map item {id}"))["preview"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            hint_for("p7"),
            format!(
                "payload target [embedded data: 1 URI, {} bytes; use read_element for exact attributes/content]",
                data_a.len()
            )
        );
        assert_eq!(
            hint_for("p8"),
            format!(
                "[embedded data: 2 URIs, {} bytes; use read_element for exact attributes/content]",
                data_b.len() + data_e.len()
            )
        );
        assert_eq!(
            hint_for("p9"),
            format!(
                "inline data target [embedded data: 1 URI, {} bytes; use read_element for exact attributes/content]",
                data_d.len()
            )
        );
        let relevant_ids = packet["relevant_passages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|passage| passage["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        for id in ["p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9"] {
            assert!(
                !relevant_ids.contains(&id),
                "embedded code requires an explicit read: {id}"
            );
        }

        let serialized = serde_json::to_string(&packet).unwrap();
        for hidden in [
            "hiddenJavascriptAlpha",
            "hiddenJavascriptBeta",
            "hiddenStateGamma",
            "hiddenStyleDelta",
            "hiddenStyleEpsilon",
            "QUxQSEE",
            "QkVUQQ",
            "R0lGODlh",
            "REVTVEE",
            "RVBTSUxPTg",
            "SlM=",
        ] {
            assert!(
                !serialized.contains(hidden),
                "hidden payload leaked: {hidden}: {serialized}"
            );
        }

        let empty: serde_json::Value =
            serde_json::from_str(&context_packet("<p>plain</p>", "", None)).unwrap();
        let composition = &empty["composition"];
        for field in [
            "javascript_elements",
            "javascript_bytes",
            "document_state_elements",
            "document_state_bytes",
            "style_elements",
            "style_bytes",
            "data_uri_count",
            "data_uri_bytes",
        ] {
            assert_eq!(composition[field], 0, "zero category: {field}");
        }
        assert_eq!(empty["map"][0]["preview"], "plain");
    }
}
