//! DET-PAP-376: the conversation's placeholder table and restoring.
//!
//! Bookkeeping only: the same value always gets the same placeholder. It never
//! decides what is personal.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// The fixed kinds the shield model answers with (REQ-PAP-377).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Person,
    Email,
    Phone,
    Address,
    Organisation,
    Identifier,
    DateOfBirth,
    Account,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Person,
        Kind::Email,
        Kind::Phone,
        Kind::Address,
        Kind::Organisation,
        Kind::Identifier,
        Kind::DateOfBirth,
        Kind::Account,
        Kind::Other,
    ];

    pub fn wire(self) -> &'static str {
        match self {
            Kind::Person => "person",
            Kind::Email => "email",
            Kind::Phone => "phone",
            Kind::Address => "address",
            Kind::Organisation => "organisation",
            Kind::Identifier => "identifier",
            Kind::DateOfBirth => "date-of-birth",
            Kind::Account => "account",
            Kind::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.wire() == raw)
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Person => "Person",
            Kind::Email => "Email",
            Kind::Phone => "Phone",
            Kind::Address => "Address",
            Kind::Organisation => "Organisation",
            Kind::Identifier => "Id",
            Kind::DateOfBirth => "DateOfBirth",
            Kind::Account => "Account",
            Kind::Other => "Other",
        }
    }
}

/// Case, whitespace and diacritics normalised (REQ-PAP-378).
pub fn norm(value: &str) -> String {
    let stripped: String = value
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect();
    stripped
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub kind: Kind,
    pub value: String,
    pub norm: String,
    pub number: u32,
}

impl Entry {
    pub fn placeholder(&self) -> String {
        placeholder(self.kind, self.number)
    }
}

pub fn placeholder(kind: Kind, number: u32) -> String {
    format!("[{} {}]", kind.label(), number)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct TableFile {
    schema: u32,
    entries: Vec<Entry>,
}

impl Table {
    pub fn number_of(&self, kind: Kind, norm: &str) -> Option<u32> {
        self.entries
            .iter()
            .find(|entry| entry.kind == kind && entry.norm == norm)
            .map(|entry| entry.number)
    }

    pub fn next_number(&self, kind: Kind) -> u32 {
        self.entries
            .iter()
            .filter(|entry| entry.kind == kind)
            .map(|entry| entry.number)
            .max()
            .unwrap_or(0)
            + 1
    }

    /// A lone word of exactly one numbered person name reuses that number.
    pub fn person_number_for_word(&self, word_norm: &str) -> Option<u32> {
        if word_norm.contains(' ') || word_norm.is_empty() {
            return None;
        }
        let mut numbers: Vec<u32> = self
            .entries
            .iter()
            .filter(|entry| entry.kind == Kind::Person)
            .filter(|entry| entry.norm.split(' ').any(|w| w == word_norm))
            .map(|entry| entry.number)
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        (numbers.len() == 1).then(|| numbers[0])
    }

    /// Record `value` under `number` unless its normalised form is known.
    pub fn insert(&mut self, kind: Kind, value: &str, number: u32) -> bool {
        let norm = norm(value);
        if norm.is_empty() || self.number_of(kind, &norm).is_some() {
            return false;
        }
        self.entries.push(Entry {
            kind,
            value: value.to_string(),
            norm,
            number,
        });
        true
    }

    /// Placeholder → the first value recorded for it.
    pub fn restore_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for entry in &self.entries {
            map.entry(entry.placeholder())
                .or_insert_with(|| entry.value.clone());
        }
        map
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        match crate::library_fs::read_to_string(path) {
            Ok(raw) => {
                let file: TableFile = serde_json::from_str(&raw).map_err(|error| {
                    format!(
                        "the privacy shield table {} is damaged: {error}",
                        path.display()
                    )
                })?;
                if file.schema != 1 {
                    return Err(format!(
                        "the privacy shield table {} has unsupported schema {}",
                        path.display(),
                        file.schema
                    ));
                }
                Ok(Table {
                    entries: file.entries,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Table::default()),
            Err(error) => Err(format!(
                "cannot read the privacy shield table {}: {error}",
                path.display()
            )),
        }
    }

    /// Written to a sibling temporary file, then renamed.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let raw = serde_json::to_vec_pretty(&TableFile {
            schema: 1,
            entries: self.entries.clone(),
        })
        .map_err(|error| error.to_string())?;
        super::store::write_atomically(path, &raw)
    }
}

/// Restore every complete placeholder of `map` in `text`; anything else in
/// brackets stays as written.
pub fn restore(map: &HashMap<String, String>, text: &str) -> String {
    if map.is_empty() || !text.contains('[') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let close = tail
            .char_indices()
            .take(super::rehydrate::HOLD_CHARS + 1)
            .find(|(_, c)| *c == ']')
            .map(|(at, _)| at);
        match close.and_then(|at| map.get(&tail[..=at]).map(|value| (at, value))) {
            Some((at, value)) => {
                out.push_str(value);
                rest = &tail[at + 1..];
            }
            None => {
                out.push('[');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Restore every string inside a JSON value.
pub fn restore_json(map: &HashMap<String, String>, value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(restore(map, text)),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(|item| restore_json(map, item)).collect())
        }
        serde_json::Value::Object(fields) => serde_json::Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.clone(), restore_json(map, item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-903
    /// COUNTEREXAMPLE: a corrupt table is silently emptied; an unknown bracket
    /// is altered; the same value gets two numbers.
    #[test]
    fn ut_pap_903_table_file_round_trips_and_refuses_damage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tables").join("abc.json");
        assert_eq!(Table::load(&path).unwrap(), Table::default());
        let mut table = Table::default();
        assert!(table.insert(Kind::Person, "Müller", 1));
        assert!(
            !table.insert(Kind::Person, "MÜLLER", 1),
            "same normalised value"
        );
        assert!(!table.insert(Kind::Person, "Muller ", 1));
        assert_eq!(table.number_of(Kind::Person, &norm("muller")), Some(1));
        table.save(&path).unwrap();
        assert_eq!(Table::load(&path).unwrap(), table);
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(leftovers, ["abc.json"], "no temporary file is left");
        std::fs::write(&path, "{not json").unwrap();
        assert!(Table::load(&path).unwrap_err().contains("damaged"));
    }

    #[test]
    fn ut_pap_903_restore_replaces_only_known_placeholders() {
        let mut table = Table::default();
        table.insert(Kind::Person, "Ann Lee", 1);
        table.insert(Kind::Person, "Lee", 1);
        table.insert(Kind::Email, "ann@example.org", 1);
        let map = table.restore_map();
        assert_eq!(map["[Person 1]"], "Ann Lee", "the first value restores");
        assert_eq!(
            restore(
                &map,
                "Dear [Person 1] ([Email 1]), see [note] and [Person 9]."
            ),
            "Dear Ann Lee (ann@example.org), see [note] and [Person 9]."
        );
        let args = serde_json::json!({"html": "<p>[Person 1]</p>", "list": ["[Email 1]", 3]});
        assert_eq!(
            restore_json(&map, &args),
            serde_json::json!({"html": "<p>Ann Lee</p>", "list": ["ann@example.org", 3]})
        );
        assert_eq!(table.person_number_for_word("lee"), Some(1));
    }
}
