//! Source access and disclosure contracts (REQ-PAP-083, REQ-PAP-152).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceAccessDisclosure {
    pub id: String,
    pub timestamp: String,
    pub operation: String,
    pub path: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// REQ-PAP-109 (issue #285): the stable name of the refusal beside its
    /// English text, so the reader is told why in their own language. Additive
    /// — a record written before this field loads with `None` and keeps
    /// rendering its stored English exactly as it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_code: Option<String>,
    /// REQ-PAP-152: a search says what it looked for and how much it found in
    /// structured values rather than a composed sentence, so the browser can
    /// write that sentence in the reader's language. A server-composed English
    /// summary would be the one row of the conversation that never translates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchDisclosure>,
}

/// Content-free by construction: counts, stable keys, and the model's own
/// query. No matched line, context line, or file byte appears here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchDisclosure {
    /// `text` or `names` — a key the browser translates, not copy.
    pub scope: String,
    /// `literal`, `case_insensitive`, or `regex` — likewise a key.
    pub mode: String,
    /// What the model asked for. Left as written for the same reason a path is:
    /// it is the thing that was searched for, not Papyrus's words about it.
    pub pattern: String,
    pub matches: usize,
    /// Files represented by a match — containing text for a content search or
    /// carrying the matching path for a name search. On its own this cannot
    /// say whether a search found nothing or never got there, which is why
    /// `examined` sits beside it (REQ-PAP-152).
    pub files: usize,
    /// Files the walk considered. A search reporting many of these and no
    /// matches looked and found nothing; one reporting none never started.
    /// Defaulted so a chat recorded before this field existed still renders.
    #[serde(default)]
    pub examined: usize,
    /// Key naming the ceiling that ended the search, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    /// REQ-PAP-153: how many sources a search covered, present only when it
    /// covered all of them. Such a row has no single path to show, so this is
    /// what tells the reader what was looked in — a count the browser renders
    /// in its own language, never a sentence composed here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<usize>,
}

impl SearchDisclosure {
    pub(crate) fn across(mut self, sources: usize) -> Self {
        self.sources = Some(sources);
        self
    }
}

#[derive(Debug, Clone, Copy)]
pub enum FileReadRange {
    Bytes { offset: u64, count: usize },
    Lines { start: u64, count: usize },
}

impl FileReadRange {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Bytes { offset, count } => {
                format!(
                    "bytes {offset}–{}",
                    offset.saturating_add(count as u64).saturating_sub(1)
                )
            }
            Self::Lines { start, count } => {
                format!(
                    "lines {start}–{}",
                    start.saturating_add(count as u64).saturating_sub(1)
                )
            }
        }
    }
}

pub struct ToolAccessResult {
    pub result_text: String,
    pub disclosure: SourceAccessDisclosure,
}
