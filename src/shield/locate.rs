//! DET-PAP-376: units, locating a found span, match-back and short forms.
//!
//! Ported from `locate_all`, `match_back` and `short_forms` in
//! `scripts/shield-train/evaluate.py` (PR #1477, spike report section 7.1). They
//! decide nothing about what is personal: they only find where the shield
//! model's own answers stand in the text. Everything works on characters and
//! returns byte ranges into the text.

use std::collections::BTreeSet;

/// REQ-PAP-378: a unit is at most this many bytes.
pub const UNIT_BYTES: usize = 1200;
/// Match-back edits at most this share of the span's characters.
pub const MATCH_BACK_SHARE: f64 = 0.2;
/// Spans shorter than this are never matched back.
pub const MATCH_BACK_MIN: usize = 4;
/// Words shorter than this never spread as short forms.
pub const SHORT_FORM_MIN: usize = 3;
/// A word of an all-lowercase name spreads only from this length.
pub const LOWERCASE_SHORT_FORM_MIN: usize = 4;

pub type Range = (usize, usize);

/// Split a text into units of at most [`UNIT_BYTES`] bytes: whole lines first,
/// a longer line at a sentence end, else at whitespace, else at a character
/// boundary. Returns `(byte offset, unit)`.
pub fn units(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        let line_start = end;
        let line_end = line_start + line.len();
        if line_end - start <= UNIT_BYTES {
            end = line_end;
            continue;
        }
        if end > start {
            out.push((start, &text[start..end]));
        }
        start = line_start;
        while line_end - start > UNIT_BYTES {
            let cut = cut_point(text, start, start + UNIT_BYTES);
            out.push((start, &text[start..cut]));
            start = cut;
        }
        end = line_end;
    }
    if end > start {
        out.push((start, &text[start..end]));
    }
    out
}

/// Where to end a piece that starts at `start` and may reach at most `limit`.
fn cut_point(text: &str, start: usize, limit: usize) -> usize {
    let mut limit = limit;
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let window = &text[start..limit];
    let chars: Vec<(usize, char)> = window.char_indices().collect();
    // A sentence end: terminal punctuation followed by whitespace (`。` alone).
    for i in (0..chars.len()).rev() {
        let (at, c) = chars[i];
        if c == '。' {
            return start + at + c.len_utf8();
        }
        if matches!(c, '.' | '!' | '?') {
            if let Some(&(next_at, next)) = chars.get(i + 1) {
                if next.is_whitespace() {
                    return start + next_at + next.len_utf8();
                }
            }
        }
    }
    if let Some(&(at, c)) = chars.iter().rev().find(|(_, c)| c.is_whitespace()) {
        if at > 0 {
            return start + at + c.len_utf8();
        }
    }
    if limit > start {
        limit
    } else {
        // A single character longer than the limit cannot exist (4 bytes max).
        start + text[start..].chars().next().map_or(0, char::len_utf8)
    }
}

/// Every occurrence of `span`, equal up to whitespace: its non-whitespace
/// characters in order with only whitespace between them, case exact,
/// leftmost and non-overlapping.
pub fn locate_all(text: &str, span: &str) -> Vec<Range> {
    let key: Vec<char> = span.chars().filter(|c| !c.is_whitespace()).collect();
    if key.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 != key[0] {
            i += 1;
            continue;
        }
        let (mut j, mut k) = (1, i + 1);
        while j < key.len() {
            while k < chars.len() && chars[k].1.is_whitespace() {
                k += 1;
            }
            if k < chars.len() && chars[k].1 == key[j] {
                j += 1;
                k += 1;
            } else {
                break;
            }
        }
        if j == key.len() {
            let (last_at, last) = chars[k - 1];
            found.push((chars[i].0, last_at + last.len_utf8()));
            i = k;
        } else {
            i += 1;
        }
    }
    found
}

fn lower(c: char) -> impl Iterator<Item = char> {
    c.to_lowercase()
}

/// Where `span` does not occur, the stretches it was copied from with small
/// changes: Sellers' approximate substring alignment over the lowercased text
/// with whitespace ignored, at most a fifth of the characters edited.
pub fn match_back(text: &str, span: &str) -> Vec<Range> {
    let key: Vec<char> = span
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(lower)
        .collect();
    if key.len() < MATCH_BACK_MIN {
        return Vec::new();
    }
    let budget = ((key.len() as f64 * MATCH_BACK_SHARE).floor() as usize).max(1);
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    // Stripped, lowercased text; each character maps to its original index.
    let mut t: Vec<char> = Vec::new();
    let mut origin: Vec<usize> = Vec::new();
    for (index, &(_, c)) in chars.iter().enumerate() {
        if c.is_whitespace() {
            continue;
        }
        for l in lower(c) {
            t.push(l);
            origin.push(index);
        }
    }
    let m = key.len();
    let mut prev: Vec<(usize, usize)> = (0..=m).map(|j| (j, 0)).collect();
    let mut ends: Vec<(usize, usize, usize)> = Vec::new();
    for (i, &ch) in t.iter().enumerate() {
        let i = i + 1;
        let mut cur: Vec<(usize, usize)> = Vec::with_capacity(m + 1);
        cur.push((0, i));
        for j in 1..=m {
            let sub = (prev[j - 1].0 + usize::from(key[j - 1] != ch), prev[j - 1].1);
            let dele = (prev[j].0 + 1, prev[j].1);
            let ins = (cur[j - 1].0 + 1, cur[j - 1].1);
            cur.push(sub.min(dele).min(ins));
        }
        if cur[m].0 <= budget {
            ends.push((cur[m].0, cur[m].1, i));
        }
        prev = cur;
    }
    ends.sort();
    let mut found: Vec<(usize, usize, usize)> = Vec::new();
    for (cost, start, end) in ends {
        if end > start && found.iter().all(|&(_, a, b)| end <= a || start >= b) {
            found.push((cost, start, end));
        }
    }
    found.sort_by_key(|&(_, start, _)| start);
    let mut ranges: Vec<Range> = Vec::new();
    for (_, a, b) in found {
        let first = chars[origin[a]].0;
        let (last_at, last) = chars[origin[b - 1]];
        let range = (first, last_at + last.len_utf8());
        // Two stretches can map to one original character (an expanding
        // lowercase); keep each range once.
        if ranges.last() != Some(&range) {
            ranges.push(range);
        }
    }
    ranges
}

/// A short form of found names: where it stands and which found names (their
/// indices in the caller's list) it was taken from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortForm {
    pub range: Range,
    pub sources: BTreeSet<usize>,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The words of a name: a letter followed by letters, digits, `_`, `'`, `’`
/// or `-`.
fn name_words(name: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut iter = name.char_indices().peekable();
    while let Some((at, c)) = iter.next() {
        if !c.is_alphabetic() {
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some(&(next_at, next)) = iter.peek() {
            if is_word_char(next) || matches!(next, '\'' | '’' | '-') {
                end = next_at + next.len_utf8();
                iter.next();
            } else {
                break;
            }
        }
        words.push(&name[at..end]);
    }
    words
}

fn fold(s: &str) -> String {
    s.chars().flat_map(lower).collect()
}

/// Each word of a found person name, wherever it stands alone elsewhere in
/// the same text. `people` holds, per found person name, its located ranges.
/// `taken` are all ranges already replaced (any kind).
pub fn short_forms(text: &str, people: &[Vec<Range>], taken: &[Range]) -> Vec<ShortForm> {
    // word (folded) -> (capitalised-only, sources); insertion order kept.
    let mut words: Vec<(String, bool, BTreeSet<usize>)> = Vec::new();
    for (source, locs) in people.iter().enumerate() {
        for &(a, b) in locs {
            let name = &text[a..b];
            let lowercase_name = name == name.to_lowercase() && name != name.to_uppercase();
            for w in name_words(name) {
                let length = w.chars().count();
                if length < SHORT_FORM_MIN {
                    continue;
                }
                let first = w.chars().next().unwrap_or(' ');
                let capitalised = if first.is_uppercase() {
                    true
                } else if !first.is_lowercase()
                    || (lowercase_name && length >= LOWERCASE_SHORT_FORM_MIN)
                {
                    // A script without capitals, or a name written all in lowercase.
                    false
                } else {
                    continue; // a particle inside a capitalised name
                };
                let folded = fold(w);
                match words.iter_mut().find(|(word, _, _)| *word == folded) {
                    Some((_, _, sources)) => {
                        sources.insert(source);
                    }
                    None => words.push((folded, capitalised, BTreeSet::from([source]))),
                }
            }
        }
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut taken: Vec<Range> = taken.to_vec();
    let mut extra = Vec::new();
    for (word, capitalised, sources) in words {
        let key: Vec<char> = word.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if i > 0 && is_word_char(chars[i - 1].1) {
                i += 1;
                continue;
            }
            let Some(end) = match_folded(&chars, i, &key) else {
                i += 1;
                continue;
            };
            if end < chars.len() && is_word_char(chars[end].1) {
                i += 1;
                continue;
            }
            let start_byte = chars[i].0;
            let (last_at, last) = chars[end - 1];
            let range = (start_byte, last_at + last.len_utf8());
            let skip = capitalised && !chars[i].1.is_uppercase();
            if !skip && taken.iter().all(|&(a, b)| range.1 <= a || range.0 >= b) {
                taken.push(range);
                extra.push(ShortForm {
                    range,
                    sources: sources.clone(),
                });
            }
            i = end;
        }
    }
    extra
}

/// Case-insensitive match of `key` (already folded) at character `i`; the
/// index after the match.
fn match_folded(chars: &[(usize, char)], i: usize, key: &[char]) -> Option<usize> {
    let mut k = 0;
    let mut at = i;
    while k < key.len() {
        let (_, c) = *chars.get(at)?;
        for l in lower(c) {
            if key.get(k) != Some(&l) {
                return None;
            }
            k += 1;
        }
        at += 1;
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts<'a>(text: &'a str, ranges: &[Range]) -> Vec<&'a str> {
        ranges.iter().map(|&(a, b)| &text[a..b]).collect()
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-901
    /// COUNTEREXAMPLE: a mention with an extra space leaks; a typo-corrected
    /// answer is dropped; a short span is fuzzily matched anywhere.
    #[test]
    fn ut_pap_901_locate_all_is_whitespace_tolerant_and_case_exact() {
        let text = "Call Man fred or Manfred";
        assert_eq!(
            texts(text, &locate_all(text, "Manfred")),
            ["Man fred", "Manfred"]
        );
        let text = "Write to Ann Lee today";
        assert_eq!(texts(text, &locate_all(text, "Ann  Lee")), ["Ann Lee"]);
        assert!(locate_all(text, "ann lee").is_empty());
        assert!(locate_all(text, "   ").is_empty());
        let text = "Grüße an Jürgen und Jürgen";
        assert_eq!(
            texts(text, &locate_all(text, "Jürgen")),
            ["Jürgen", "Jürgen"]
        );
    }

    #[test]
    fn ut_pap_901_match_back_recovers_a_corrected_copy() {
        let text = "Hi Brandn Walsh!";
        assert_eq!(
            texts(text, &match_back(text, "Brandon Walsh")),
            ["Brandn Walsh"]
        );
        // Shorter than four characters: never matched back.
        assert!(match_back("Hi Ann", "Anm").is_empty());
        // More than a fifth edited: nothing.
        assert!(match_back("Hi Bxxxdn Walsh", "Brandon Walsh").is_empty());
        let text = "Brandn Walsh met Brandon Wlsh";
        assert_eq!(
            texts(text, &match_back(text, "Brandon Walsh")),
            ["Brandn Walsh", "Brandon Wlsh"]
        );
        // Case and whitespace are ignored, the original text is returned.
        let text = "dear MUELER Hans";
        assert_eq!(texts(text, &match_back(text, "Mueller")), ["MUELER"]);
    }

    #[test]
    fn ut_pap_901_units_respect_the_limit_and_boundaries() {
        let small = "one\ntwo\nthree\n";
        assert_eq!(units(small), vec![(0, small)]);
        let line = format!("{}\n", "word ".repeat(59)); // 296 bytes
        let text = line.repeat(10);
        let parts = units(&text);
        assert!(parts.len() >= 3);
        let mut rebuilt = String::new();
        for (offset, unit) in &parts {
            assert!(unit.len() <= UNIT_BYTES);
            assert_eq!(&text[*offset..*offset + unit.len()], *unit);
            assert!(unit.ends_with('\n'), "cut at a line end");
            rebuilt.push_str(unit);
        }
        assert_eq!(rebuilt, text);
        // One long line is cut after a sentence end.
        let sentence = "This is a sentence that ends here. ";
        let long = sentence.repeat(60);
        let parts = units(&long);
        assert!(parts.iter().all(|(_, u)| u.len() <= UNIT_BYTES));
        assert!(parts[0].1.ends_with(". "));
        assert_eq!(parts.iter().map(|(_, u)| *u).collect::<String>(), long);
        // No spaces, multi-byte: cut at a character boundary.
        let cjk = "東京都".repeat(300);
        let parts = units(&cjk);
        assert!(parts
            .iter()
            .all(|(_, u)| u.len() <= UNIT_BYTES && !u.is_empty()));
        assert_eq!(parts.iter().map(|(_, u)| *u).collect::<String>(), cjk);
    }

    fn people(text: &str, names: &[&str]) -> Vec<Vec<Range>> {
        names.iter().map(|n| locate_all(text, n)).collect()
    }

    fn taken_of(people: &[Vec<Range>]) -> Vec<Range> {
        people.iter().flatten().copied().collect()
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-902
    /// COUNTEREXAMPLE: a particle spreads to every "das"; a lowercase common
    /// word spreads from a capitalised name; part of a longer word is replaced.
    #[test]
    fn ut_pap_902_short_forms_follow_the_texts_capitals() {
        let text = "Brandon Walsh called. Walsh said Brandon would ask walsh. Walshman too.";
        let found = people(text, &["Brandon Walsh"]);
        let forms = short_forms(text, &found, &taken_of(&found));
        let found_words: BTreeSet<&str> =
            forms.iter().map(|f| &text[f.range.0..f.range.1]).collect();
        assert_eq!(found_words, BTreeSet::from(["Walsh", "Brandon"]));
        assert_eq!(
            forms.len(),
            2,
            "lowercase walsh and Walshman are not short forms"
        );

        let text = "Ana das Neves wrote. Neves and das Haus.";
        let found = people(text, &["Ana das Neves"]);
        let forms = short_forms(text, &found, &taken_of(&found));
        assert_eq!(
            texts(text, &forms.iter().map(|f| f.range).collect::<Vec<_>>()),
            ["Neves"]
        );

        let text = "brandon walsh here. walsh and Walsh, ann lee and lee.";
        let found = people(text, &["brandon walsh", "ann lee"]);
        let forms = short_forms(text, &found, &taken_of(&found));
        let spread: Vec<&str> = forms.iter().map(|f| &text[f.range.0..f.range.1]).collect();
        assert_eq!(
            spread,
            ["walsh", "Walsh"],
            "a 3-letter lowercase word does not spread"
        );

        let text = "Anna Berg and Tom Berg. Berg left. Anna stayed. Li Wu and Li.";
        let found = people(text, &["Anna Berg", "Tom Berg", "Li Wu"]);
        let forms = short_forms(text, &found, &taken_of(&found));
        let berg = forms
            .iter()
            .find(|f| &text[f.range.0..f.range.1] == "Berg")
            .unwrap();
        assert_eq!(berg.sources, BTreeSet::from([0, 1]));
        let anna = forms
            .iter()
            .find(|f| &text[f.range.0..f.range.1] == "Anna")
            .unwrap();
        assert_eq!(anna.sources, BTreeSet::from([0]));
        assert!(forms.iter().all(|f| &text[f.range.0..f.range.1] != "Li"));
    }
}
