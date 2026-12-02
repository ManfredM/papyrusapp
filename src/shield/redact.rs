//! DET-PAP-376: placing the shield model's findings and numbering them.

use std::collections::BTreeSet;

use super::locate::{self, Range};
use super::table::{norm, placeholder, Kind, Table};

/// One item of the shield model's answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Finding {
    pub span: String,
    pub kind: Kind,
}

/// A unit's findings: the unit's byte offset in the text, and what the model found.
#[derive(Debug, Clone)]
pub struct UnitFindings {
    pub offset: usize,
    pub len: usize,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redaction {
    pub text: String,
    /// Found by the model but placed nowhere in the text (REQ-PAP-378).
    pub unplaced: Vec<Finding>,
    pub table_changed: bool,
}

#[derive(Debug, Clone)]
enum Source {
    Finding,
    /// Normalised full names the short form came from.
    ShortForm(BTreeSet<String>),
    Known(u32),
}

#[derive(Debug, Clone)]
struct Candidate {
    range: Range,
    kind: Kind,
    source: Source,
}

/// Replace every placed finding, short form and known table value of `text`
/// by its placeholder. `keep_names` drops person findings, their short forms
/// and person table entries first (REQ-PAP-379).
pub fn redact(
    text: &str,
    units: &[UnitFindings],
    table: &mut Table,
    keep_names: bool,
) -> Redaction {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut unplaced = Vec::new();
    for unit in units {
        let body = &text[unit.offset..unit.offset + unit.len];
        let mut people: Vec<Vec<Range>> = Vec::new();
        let mut people_norms: Vec<String> = Vec::new();
        let mut taken: Vec<Range> = Vec::new();
        for finding in &unit.findings {
            if keep_names && finding.kind == Kind::Person {
                continue;
            }
            let mut locs = locate::locate_all(body, &finding.span);
            if locs.is_empty() {
                locs = locate::match_back(body, &finding.span);
            }
            if locs.is_empty() {
                unplaced.push(finding.clone());
                continue;
            }
            taken.extend(locs.iter().copied());
            if finding.kind == Kind::Person {
                people_norms.push(norm(&body[locs[0].0..locs[0].1]));
                people.push(locs.clone());
            }
            for (a, b) in locs {
                candidates.push(Candidate {
                    range: (unit.offset + a, unit.offset + b),
                    kind: finding.kind,
                    source: Source::Finding,
                });
            }
        }
        for form in locate::short_forms(body, &people, &taken) {
            let names = form
                .sources
                .iter()
                .map(|&i| people_norms[i].clone())
                .collect();
            candidates.push(Candidate {
                range: (unit.offset + form.range.0, unit.offset + form.range.1),
                kind: Kind::Person,
                source: Source::ShortForm(names),
            });
        }
    }
    for entry in &table.entries {
        if keep_names && entry.kind == Kind::Person {
            continue;
        }
        for range in locate::locate_all(text, &entry.value) {
            if !whole_word(text, range) {
                continue;
            }
            candidates.push(Candidate {
                range,
                kind: entry.kind,
                source: Source::Known(entry.number),
            });
        }
    }
    // Longest first, then leftmost; overlapping candidates lose.
    candidates.sort_by(|a, b| {
        (b.range.1 - b.range.0)
            .cmp(&(a.range.1 - a.range.0))
            .then(a.range.0.cmp(&b.range.0))
    });
    let mut placed: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if placed
            .iter()
            .all(|p| candidate.range.1 <= p.range.0 || candidate.range.0 >= p.range.1)
        {
            placed.push(candidate);
        }
    }
    placed.sort_by_key(|c| c.range.0);
    // Full findings are numbered before short forms, so a short form that
    // stands before its full name still gets the full name's number.
    let mut numbers: Vec<u32> = vec![0; placed.len()];
    let mut changed = false;
    for pass in 0..2 {
        for (index, candidate) in placed.iter().enumerate() {
            let short = matches!(candidate.source, Source::ShortForm(_));
            if (pass == 0) == short {
                continue;
            }
            let value = &text[candidate.range.0..candidate.range.1];
            numbers[index] = match &candidate.source {
                Source::Known(number) => *number,
                source => {
                    let key = norm(value);
                    let number = table
                        .number_of(candidate.kind, &key)
                        .or_else(|| match source {
                            Source::ShortForm(names) if names.len() == 1 => names
                                .iter()
                                .next()
                                .and_then(|name| table.number_of(Kind::Person, name)),
                            Source::ShortForm(_) => None,
                            _ if candidate.kind == Kind::Person => {
                                table.person_number_for_word(&key)
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| table.next_number(candidate.kind));
                    changed |= table.insert(candidate.kind, value, number);
                    number
                }
            };
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (candidate, number) in placed.iter().zip(numbers) {
        out.push_str(&text[at..candidate.range.0]);
        out.push_str(&placeholder(candidate.kind, number));
        at = candidate.range.1;
    }
    out.push_str(&text[at..]);
    Redaction {
        text: out,
        unplaced,
        table_changed: changed,
    }
}

/// A known value counts only where it stands as a whole word: no word
/// character directly before or after a value that begins or ends with one.
fn whole_word(text: &str, (start, end): Range) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let value = &text[start..end];
    let starts_word = value.chars().next().is_some_and(word);
    let ends_word = value.chars().next_back().is_some_and(word);
    let before = text[..start].chars().next_back().is_some_and(word);
    let after = text[end..].chars().next().is_some_and(word);
    !(starts_word && before) && !(ends_word && after)
}

/// Replace only values the table already knows (no findings).
pub fn apply_table(text: &str, table: &mut Table, keep_names: bool) -> String {
    redact(text, &[], table, keep_names).text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str, findings: &[(&str, Kind)]) -> Vec<UnitFindings> {
        vec![UnitFindings {
            offset: 0,
            len: text.len(),
            findings: findings
                .iter()
                .map(|(s, k)| Finding {
                    span: s.to_string(),
                    kind: *k,
                })
                .collect(),
        }]
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-903
    /// COUNTEREXAMPLE: the same person gets two numbers; a short form gets a
    /// fresh number; a known value leaks in later text; keep-names replaces names.
    #[test]
    fn ut_pap_903_numbering_short_forms_and_table_reuse() {
        let mut table = Table::default();
        let text = "Brandon Walsh wrote to ann@example.org. Walsh and Anna Berg and Tom Berg met; Berg left.";
        let r = redact(
            text,
            &one(
                text,
                &[
                    ("Brandon Walsh", Kind::Person),
                    ("ann@example.org", Kind::Email),
                    ("Anna Berg", Kind::Person),
                    ("Tom Berg", Kind::Person),
                ],
            ),
            &mut table,
            false,
        );
        assert_eq!(
            r.text,
            "[Person 1] wrote to [Email 1]. [Person 1] and [Person 2] and [Person 3] met; [Person 4] left."
        );
        assert!(r.table_changed);
        // Diacritics and case: the same person.
        let text = "Dear Müller, MÜLLER and Muller";
        let r = redact(
            text,
            &one(
                text,
                &[
                    ("Müller", Kind::Person),
                    ("MÜLLER", Kind::Person),
                    ("Muller", Kind::Person),
                ],
            ),
            &mut table,
            false,
        );
        assert_eq!(r.text, "Dear [Person 5], [Person 5] and [Person 5]");
        // A later lone finding of one name's word reuses its number.
        let text = "Walsh called again.";
        let r = redact(
            text,
            &one(text, &[("Walsh", Kind::Person)]),
            &mut table,
            false,
        );
        assert_eq!(r.text, "[Person 1] called again.");
        // A known value is replaced in later text with no finding at all.
        assert_eq!(
            apply_table("I told Brandon Walsh.", &mut table, false),
            "I told [Person 1]."
        );
        // Only as a whole word: a known "Read" stays inside "Readme" and "Already".
        table.insert(Kind::Person, "Read", 9);
        assert_eq!(
            apply_table("Read the Readme. Already read? Read.", &mut table, false),
            "[Person 9] the Readme. Already read? [Person 9]."
        );
        // The longest overlapping candidate wins.
        let text = "Ann Lee-Smith";
        let r = redact(
            text,
            &one(
                text,
                &[("Ann Lee", Kind::Person), ("Ann Lee-Smith", Kind::Person)],
            ),
            &mut Table::default(),
            false,
        );
        assert_eq!(r.text, "[Person 1]");
        // A finding that cannot be placed is recorded, never dropped.
        let text = "Nothing here";
        let r = redact(
            text,
            &one(text, &[("Zoltan Kovacs", Kind::Person)]),
            &mut Table::default(),
            false,
        );
        assert_eq!(
            r.unplaced,
            vec![Finding {
                span: "Zoltan Kovacs".into(),
                kind: Kind::Person
            }]
        );
    }

    #[test]
    fn ut_pap_903_keep_names_replaces_everything_but_people() {
        let mut table = Table::default();
        table.insert(Kind::Person, "Ruth Keller", 1);
        let text = "Ruth Keller (Keller) at +41 79 555 01 23";
        let r = redact(
            text,
            &one(
                text,
                &[
                    ("Ruth Keller", Kind::Person),
                    ("+41 79 555 01 23", Kind::Phone),
                ],
            ),
            &mut table,
            true,
        );
        assert_eq!(r.text, "Ruth Keller (Keller) at [Phone 1]");
    }
}
