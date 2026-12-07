//! Recoverable, change-based document body/design history (DET-PAP-189).

use crate::library_fs as fs;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::render::render_standalone;
use super::repository::DocumentStore;
use crate::store::{now_rfc3339, Document, DocumentMeta, StoreError, VersionToken};

/// Document history and its crash journal (#1193: reversible changes).
pub(crate) const HISTORY_VERSION: u8 = 2;
/// The earlier complete-snapshot document format; read as no history.
const SNAPSHOT_HISTORY_VERSION: u8 = 1;
/// How long one change may spend finding its smallest edits.
const DIFF_DEADLINE: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Direct,
    Assistant,
    Image,
    State,
    Design,
    Review,
    /// REQ-PAP-177 / DET-PAP-161 (issue #378): the explicit act that empties a
    /// document's entered values. Its own kind so Undo names what it undoes.
    StateCleared,
}

/// The content owner decides how one entry describes its change and validates
/// it; cursor semantics are shared.
/// REQ-PAP-330 / DET-PAP-325: no second style-specific reversal algorithm.
pub(crate) trait HistoryContent: Clone + PartialEq {
    const HISTORY_VERSION: u8;
    type Change: Clone + PartialEq + std::fmt::Debug + Serialize + DeserializeOwned;

    fn validate_history(&self) -> Result<(), StoreError>;
    /// `None` when nothing changed.
    fn record(before: &Self, after: &Self) -> Option<Self::Change>;
    fn validate_change(change: &Self::Change) -> Result<(), StoreError>;
    fn forward(&self, change: &Self::Change) -> Result<Self, StoreError>;
    fn reverse(&self, change: &Self::Change) -> Result<Self, StoreError>;
}

/// Content whose entries keep the complete before and after values. The style
/// workspace uses this: its history lives only inside one unsaved draft.
pub(crate) trait SnapshotContent:
    Clone + PartialEq + std::fmt::Debug + Serialize + DeserializeOwned
{
    fn validate_history(&self) -> Result<(), StoreError>;
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SnapshotChange<T> {
    pub(crate) before: T,
    pub(crate) after: T,
}

fn adjacent_mismatch() -> StoreError {
    StoreError::Corrupt("content does not match the adjacent history snapshot".into())
}

impl<T: SnapshotContent> HistoryContent for T {
    const HISTORY_VERSION: u8 = 1;
    type Change = SnapshotChange<T>;

    fn validate_history(&self) -> Result<(), StoreError> {
        SnapshotContent::validate_history(self)
    }

    fn record(before: &Self, after: &Self) -> Option<Self::Change> {
        (before != after).then(|| SnapshotChange {
            before: before.clone(),
            after: after.clone(),
        })
    }

    fn validate_change(change: &Self::Change) -> Result<(), StoreError> {
        SnapshotContent::validate_history(&change.before)?;
        SnapshotContent::validate_history(&change.after)?;
        if change.before == change.after {
            return Err(StoreError::Corrupt(
                "content history contains a no-op entry".into(),
            ));
        }
        Ok(())
    }

    fn forward(&self, change: &Self::Change) -> Result<Self, StoreError> {
        if self != &change.before {
            return Err(adjacent_mismatch());
        }
        Ok(change.after.clone())
    }

    fn reverse(&self, change: &Self::Change) -> Result<Self, StoreError> {
        if self != &change.after {
            return Err(adjacent_mismatch());
        }
        Ok(change.before.clone())
    }
}

/// The editable state of one document: canonical body plus design name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentState {
    pub(crate) body_html: String,
    pub(crate) design: String,
}

impl DocumentState {
    pub(crate) fn new(body_html: String, design: String) -> Self {
        Self { body_html, design }
    }

    fn revision(&self) -> String {
        binding(&self.body_html, &self.design)
    }
}

fn binding(body_html: &str, design: &str) -> String {
    VersionToken::digest(&format!("{}:{body_html}{design}", body_html.len()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RevisionSide {
    pub(crate) design: String,
    pub(crate) revision: String,
}

/// One edited range of the before body: `removed` at byte offset `at` becomes
/// `inserted`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct TextEdit {
    pub(crate) at: usize,
    pub(crate) removed: String,
    pub(crate) inserted: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct DocumentChange {
    pub(crate) before: RevisionSide,
    pub(crate) after: RevisionSide,
    pub(crate) edits: Vec<TextEdit>,
}

fn corrupt_change(reason: &str) -> StoreError {
    StoreError::Corrupt(format!("document history change {reason}"))
}

/// Apply `edits` to `text`, replacing `from(edit)` by `to(edit)`. Offsets are
/// before-side offsets; `shifted` translates them to the side being rewritten.
fn apply_edits(
    text: &str,
    edits: &[TextEdit],
    shifted: bool,
    from: impl Fn(&TextEdit) -> &str,
    to: impl Fn(&TextEdit) -> &str,
) -> Result<String, StoreError> {
    let mut out = String::with_capacity(text.len());
    let mut position = 0usize;
    let mut shift = 0isize;
    for edit in edits {
        let at = if shifted {
            usize::try_from(edit.at as isize + shift)
                .map_err(|_| corrupt_change("has an offset before the start"))?
        } else {
            edit.at
        };
        let found = from(edit);
        let end = at
            .checked_add(found.len())
            .ok_or_else(|| corrupt_change("has an impossible range"))?;
        if at < position || end > text.len() {
            return Err(corrupt_change("has a range outside the document"));
        }
        if !text.is_char_boundary(at) || !text.is_char_boundary(end) {
            return Err(corrupt_change("splits a character"));
        }
        if &text[at..end] != found {
            return Err(corrupt_change("does not match the document"));
        }
        out.push_str(&text[position..at]);
        out.push_str(to(edit));
        position = end;
        shift += edit.inserted.len() as isize - edit.removed.len() as isize;
    }
    out.push_str(&text[position..]);
    Ok(out)
}

/// A complete tag, a whitespace run, an alphanumeric run, or one other character.
fn tokens(text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let len = if first == '<' {
            rest.find('>').map_or(rest.len(), |end| end + 1)
        } else if first.is_whitespace() {
            rest.find(|c: char| !c.is_whitespace())
                .unwrap_or(rest.len())
        } else if first.is_alphanumeric() {
            rest.find(|c: char| !c.is_alphanumeric())
                .unwrap_or(rest.len())
        } else {
            first.len_utf8()
        };
        result.push(&rest[..len]);
        rest = &rest[len..];
    }
    result
}

/// The exact edits turning `before` into `after`, smallest first, coarser when
/// the diff runs out of time. Every result is checked before it is returned.
fn text_edits(before: &str, after: &str, deadline: std::time::Instant) -> Vec<TextEdit> {
    let mut prefix = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let (old_rest, new_rest) = (&before[prefix..], &after[prefix..]);
    let mut suffix = old_rest
        .bytes()
        .rev()
        .zip(new_rest.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old_rest.is_char_boundary(old_rest.len() - suffix) {
        suffix -= 1;
    }
    let old = &old_rest[..old_rest.len() - suffix];
    let new = &new_rest[..new_rest.len() - suffix];
    if old == new {
        return Vec::new();
    }
    let single = vec![TextEdit {
        at: prefix,
        removed: old.to_owned(),
        inserted: new.to_owned(),
    }];
    let (old_tokens, new_tokens) = (tokens(old), tokens(new));
    let offsets = |tokens: &[&str]| {
        let mut offsets = Vec::with_capacity(tokens.len() + 1);
        let mut sum = 0;
        offsets.push(0);
        for token in tokens {
            sum += token.len();
            offsets.push(sum);
        }
        offsets
    };
    let (old_at, new_at) = (offsets(&old_tokens), offsets(&new_tokens));
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Myers,
        &old_tokens,
        &new_tokens,
        Some(deadline),
    );
    let mut edits = Vec::new();
    let mut open: Option<(usize, usize, usize, usize)> = None;
    let close = |range: Option<(usize, usize, usize, usize)>, edits: &mut Vec<TextEdit>| {
        if let Some((old_start, old_end, new_start, new_end)) = range {
            edits.push(TextEdit {
                at: prefix + old_at[old_start],
                removed: old[old_at[old_start]..old_at[old_end]].to_owned(),
                inserted: new[new_at[new_start]..new_at[new_end]].to_owned(),
            });
        }
    };
    for op in ops {
        let (tag, old_range, new_range) = op.as_tag_tuple();
        if tag == similar::DiffTag::Equal {
            close(open.take(), &mut edits);
            continue;
        }
        open = Some(match open {
            Some((old_start, _, new_start, _)) => {
                (old_start, old_range.end, new_start, new_range.end)
            }
            None => (
                old_range.start,
                old_range.end,
                new_range.start,
                new_range.end,
            ),
        });
    }
    close(open.take(), &mut edits);
    let exact = edits.iter().all(|edit| edit.removed != edit.inserted)
        && apply_edits(before, &edits, false, |e| &e.removed, |e| &e.inserted)
            .is_ok_and(|result| result == after);
    if exact {
        edits
    } else {
        single
    }
}

impl DocumentChange {
    fn between(
        before: &DocumentState,
        after: &DocumentState,
        deadline: std::time::Instant,
    ) -> Self {
        Self {
            before: RevisionSide {
                design: before.design.clone(),
                revision: before.revision(),
            },
            after: RevisionSide {
                design: after.design.clone(),
                revision: after.revision(),
            },
            edits: text_edits(&before.body_html, &after.body_html, deadline),
        }
    }
}

impl HistoryContent for DocumentState {
    const HISTORY_VERSION: u8 = HISTORY_VERSION;
    type Change = DocumentChange;

    fn validate_history(&self) -> Result<(), StoreError> {
        Ok(())
    }

    fn record(before: &Self, after: &Self) -> Option<Self::Change> {
        (before != after).then(|| {
            DocumentChange::between(before, after, std::time::Instant::now() + DIFF_DEADLINE)
        })
    }

    fn validate_change(change: &Self::Change) -> Result<(), StoreError> {
        if change.before.revision == change.after.revision {
            return Err(StoreError::Corrupt(
                "content history contains a no-op entry".into(),
            ));
        }
        if change.edits.is_empty() && change.before.design == change.after.design {
            return Err(corrupt_change("changes nothing"));
        }
        let mut end = None::<usize>;
        for edit in &change.edits {
            if edit.removed == edit.inserted {
                return Err(corrupt_change("contains an edit that changes nothing"));
            }
            if end.is_some_and(|end| edit.at <= end) {
                return Err(corrupt_change("has disordered or touching edits"));
            }
            end = Some(
                edit.at
                    .checked_add(edit.removed.len())
                    .ok_or_else(|| corrupt_change("has an impossible range"))?,
            );
        }
        Ok(())
    }

    fn forward(&self, change: &Self::Change) -> Result<Self, StoreError> {
        if self.design != change.before.design || self.revision() != change.before.revision {
            return Err(adjacent_mismatch());
        }
        let body = apply_edits(
            &self.body_html,
            &change.edits,
            false,
            |e| &e.removed,
            |e| &e.inserted,
        )?;
        let result = Self::new(body, change.after.design.clone());
        if result.revision() != change.after.revision {
            return Err(corrupt_change("does not reproduce its recorded revision"));
        }
        Ok(result)
    }

    fn reverse(&self, change: &Self::Change) -> Result<Self, StoreError> {
        if self.design != change.after.design || self.revision() != change.after.revision {
            return Err(adjacent_mismatch());
        }
        let body = apply_edits(
            &self.body_html,
            &change.edits,
            true,
            |e| &e.inserted,
            |e| &e.removed,
        )?;
        let result = Self::new(body, change.before.design.clone());
        if result.revision() != change.before.revision {
            return Err(corrupt_change("does not reproduce its recorded revision"));
        }
        Ok(result)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(bound(
    serialize = "C: Serialize, K: Serialize",
    deserialize = "C: Deserialize<'de>, K: Deserialize<'de>"
))]
pub(crate) struct HistoryEntry<C, K> {
    #[serde(flatten)]
    pub(crate) change: C,
    pub(crate) kind: K,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(bound(serialize = "K: Serialize", deserialize = "K: Deserialize<'de>"))]
pub(crate) struct ContentHistory<T: HistoryContent, K> {
    pub(crate) version: u8,
    pub(crate) cursor: usize,
    pub(crate) entries: Vec<HistoryEntry<T::Change, K>>,
}

pub(crate) type DocumentHistory = ContentHistory<DocumentState, HistoryKind>;

impl<T: HistoryContent, K> Default for ContentHistory<T, K> {
    fn default() -> Self {
        Self {
            version: T::HISTORY_VERSION,
            cursor: 0,
            entries: Vec::new(),
        }
    }
}

impl<T: HistoryContent, K> ContentHistory<T, K> {
    pub(crate) fn validate(&self) -> Result<(), StoreError> {
        if self.version != T::HISTORY_VERSION {
            return Err(StoreError::Corrupt(format!(
                "unsupported content history version {}",
                self.version
            )));
        }
        if self.cursor > self.entries.len() {
            return Err(StoreError::Corrupt(
                "content history cursor is invalid".into(),
            ));
        }
        for entry in &self.entries {
            T::validate_change(&entry.change)?;
        }
        Ok(())
    }

    /// Unbounded (#1193): nothing is ever dropped from the front.
    pub(crate) fn append(&mut self, before: T, after: T, kind: K) {
        let Some(change) = T::record(&before, &after) else {
            return;
        };
        self.entries.truncate(self.cursor);
        self.entries.push(HistoryEntry { change, kind });
        self.cursor = self.entries.len();
    }

    pub(crate) fn undo(&self) -> Option<&HistoryEntry<T::Change, K>> {
        self.cursor
            .checked_sub(1)
            .and_then(|index| self.entries.get(index))
    }

    pub(crate) fn redo(&self) -> Option<&HistoryEntry<T::Change, K>> {
        self.entries.get(self.cursor)
    }

    /// Call on a candidate history and commit it together with returned content.
    pub(crate) fn step(&mut self, current: &T, redo: bool) -> Result<T, StoreError> {
        self.validate()?;
        current.validate_history()?;
        let entry = if redo { self.redo() } else { self.undo() }.ok_or_else(|| {
            StoreError::HistoryUnavailable(if redo { "redo" } else { "undo" }.into())
        })?;
        let result = if redo {
            current.forward(&entry.change)?
        } else {
            current.reverse(&entry.change)?
        };
        if redo {
            self.cursor += 1;
        } else {
            self.cursor -= 1;
        }
        Ok(result)
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.cursor = 0;
    }
}

/// A stored history, or the earlier snapshot format that is read as none.
fn decode_document_history(raw: &str) -> Result<DocumentHistory, String> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    if value.get("version").and_then(serde_json::Value::as_u64)
        == Some(u64::from(SNAPSHOT_HISTORY_VERSION))
    {
        return Ok(DocumentHistory::default());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct TransactionSide {
    document_html: String,
    meta_json: String,
    history: DocumentHistory,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct HistoryJournal {
    version: u8,
    before: TransactionSide,
    after: TransactionSide,
}

/// The document/meta side of a journal written by an earlier snapshot-format app.
#[derive(Debug, Deserialize)]
struct SnapshotJournalSide {
    document_html: String,
    meta_json: String,
}

#[derive(Debug, Deserialize)]
struct SnapshotJournal {
    before: SnapshotJournalSide,
    after: SnapshotJournalSide,
}

fn decode_journal(raw: &str) -> Result<HistoryJournal, StoreError> {
    let unreadable = |error: String| {
        StoreError::Corrupt(format!("unreadable document history journal: {error}"))
    };
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| unreadable(error.to_string()))?;
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(version) if version == u64::from(SNAPSHOT_HISTORY_VERSION) => {
            let old: SnapshotJournal =
                serde_json::from_value(value).map_err(|error| unreadable(error.to_string()))?;
            let side = |side: SnapshotJournalSide| TransactionSide {
                document_html: side.document_html,
                meta_json: side.meta_json,
                history: DocumentHistory::default(),
            };
            Ok(HistoryJournal {
                version: HISTORY_VERSION,
                before: side(old.before),
                after: side(old.after),
            })
        }
        Some(version) if version == u64::from(HISTORY_VERSION) => {
            serde_json::from_value(value).map_err(|error| unreadable(error.to_string()))
        }
        _ => Err(StoreError::Corrupt(
            "unsupported document history journal version".into(),
        )),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryAction {
    pub kind: HistoryKind,
    pub revision: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HistoryView {
    pub undo: Option<HistoryAction>,
    pub redo: Option<HistoryAction>,
}

#[derive(Debug, Serialize)]
pub struct HistoryEnvelope {
    pub document: Document,
    #[serde(flatten)]
    pub history: HistoryView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryDirection {
    Undo,
    Redo,
}

impl DocumentStore {
    pub(crate) fn history_path(&self, id: &str) -> std::path::PathBuf {
        self.dir(id).join("history.json")
    }

    fn history_journal_path(&self, id: &str) -> std::path::PathBuf {
        self.dir(id).join("history-journal.json")
    }

    fn read_history_locked(&self, id: &str) -> Result<DocumentHistory, StoreError> {
        let path = self.history_path(id);
        let history = match fs::read_to_string(path) {
            Ok(raw) => decode_document_history(&raw).map_err(|error| {
                StoreError::Corrupt(format!("unreadable document history for '{id}': {error}"))
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                DocumentHistory::default()
            }
            Err(error) => return Err(StoreError::Io(error)),
        };
        history.validate()?;
        Ok(history)
    }

    fn write_history_locked(&self, id: &str, history: &DocumentHistory) -> Result<(), StoreError> {
        let json = serde_json::to_string_pretty(history).map_err(|error| {
            StoreError::Corrupt(format!("document history serialization failed: {error}"))
        })?;
        self.write_atomic(&self.history_path(id), &json)?;
        Ok(())
    }

    fn side_from_disk(
        &self,
        id: &str,
        history: DocumentHistory,
    ) -> Result<TransactionSide, StoreError> {
        Ok(TransactionSide {
            document_html: fs::read_to_string(self.html_path(id))?,
            meta_json: fs::read_to_string(self.meta_path(id))?,
            history,
        })
    }

    fn write_side_locked(&self, id: &str, side: &TransactionSide) -> Result<(), StoreError> {
        self.write_atomic(&self.html_path(id), &side.document_html)?;
        self.write_atomic(&self.meta_path(id), &side.meta_json)?;
        self.write_history_locked(id, &side.history)
    }

    pub(crate) fn recover_history_locked(&self, id: &str) -> Result<(), StoreError> {
        let path = self.history_journal_path(id);
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(StoreError::Io(error)),
        };
        let journal = decode_journal(&raw)?;
        journal.before.history.validate()?;
        journal.after.history.validate()?;
        let current_html = fs::read_to_string(self.html_path(id))?;
        let current_meta = fs::read_to_string(self.meta_path(id))?;
        let html_known = current_html == journal.before.document_html
            || current_html == journal.after.document_html;
        let meta_known =
            current_meta == journal.before.meta_json || current_meta == journal.after.meta_json;
        if !html_known || !meta_known {
            return Err(StoreError::Corrupt(
                "document/history journal cannot be reconciled".into(),
            ));
        }
        let use_after =
            current_html == journal.after.document_html || current_meta == journal.after.meta_json;
        let side = if use_after {
            &journal.after
        } else {
            &journal.before
        };
        self.write_side_locked(id, side)?;
        fs::remove_file(path)?;
        Ok(())
    }

    pub fn recover_history(&self, id: &str) -> Result<(), StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.recover_history_locked(id)
    }

    pub(crate) fn commit_history_change_locked(
        &self,
        current: &Document,
        mut next_meta: DocumentMeta,
        proposed_body: &str,
        design_css: &str,
        kind: HistoryKind,
    ) -> Result<DocumentMeta, StoreError> {
        self.recover_history_locked(&current.meta.id)?;
        let body = crate::tools::anchor_preserving(&current.body_html, proposed_body);
        // DET-PAP-008 (issue #1282): no write grows a document past the
        // maximum; one that leaves an over-size body no larger is admitted.
        if body.len() > crate::store::MAX_DOCUMENT_BYTES && body.len() > current.body_html.len() {
            return Err(StoreError::DocumentTooLarge {
                actual: body.len(),
                limit: crate::store::MAX_DOCUMENT_BYTES,
            });
        }
        if body == current.body_html && next_meta.design == current.meta.design {
            self.write_document(&next_meta, &body, design_css)?;
            return Ok(next_meta);
        }
        let mut history = self.read_history_locked(&current.meta.id)?;
        history.append(
            DocumentState::new(current.body_html.clone(), current.meta.design.clone()),
            DocumentState::new(body.clone(), next_meta.design.clone()),
            kind,
        );
        next_meta.modified = now_rfc3339();
        let before = self.side_from_disk(
            &current.meta.id,
            self.read_history_locked(&current.meta.id)?,
        )?;
        let meta_json = serde_json::to_string_pretty(&next_meta).map_err(|error| {
            StoreError::Corrupt(format!("metadata serialization failed: {error}"))
        })?;
        let after = TransactionSide {
            document_html: render_standalone(&next_meta, &body, design_css),
            meta_json,
            history,
        };
        self.persist_history_transaction_locked(&current.meta.id, before, after)?;
        Ok(next_meta)
    }

    /// DET-PAP-445 (issue #1739): commit a state-element-only change from the
    /// companion entry write without altering any byte outside the state
    /// element in either `body_html` or the `<head>` wrapper.
    pub(crate) fn commit_state_change_locked(
        &self,
        current: &Document,
        standalone_before: &str,
        final_body: &str,
    ) -> Result<DocumentMeta, StoreError> {
        self.recover_history_locked(&current.meta.id)?;
        let start = standalone_before
            .find(crate::store::BODY_OPEN)
            .ok_or_else(|| StoreError::Corrupt("missing papyrus body marker".into()))?
            + crate::store::BODY_OPEN.len();
        let end = standalone_before
            .rfind(crate::store::BODY_CLOSE)
            .ok_or_else(|| StoreError::Corrupt("missing closing body tag".into()))?;
        if end < start {
            return Err(StoreError::Corrupt("malformed body markers".into()));
        }
        let mut document_html =
            String::with_capacity(standalone_before.len() - (end - start) + final_body.len());
        document_html.push_str(&standalone_before[..start]);
        document_html.push_str(final_body);
        document_html.push_str(&standalone_before[end..]);

        let mut next_meta = current.meta.clone();
        next_meta.modified = now_rfc3339();
        let mut history = self.read_history_locked(&current.meta.id)?;
        history.append(
            DocumentState::new(current.body_html.clone(), current.meta.design.clone()),
            DocumentState::new(final_body.to_string(), next_meta.design.clone()),
            HistoryKind::State,
        );
        let before = self.side_from_disk(
            &current.meta.id,
            self.read_history_locked(&current.meta.id)?,
        )?;
        let meta_json = serde_json::to_string_pretty(&next_meta).map_err(|error| {
            StoreError::Corrupt(format!("metadata serialization failed: {error}"))
        })?;
        let after = TransactionSide {
            document_html,
            meta_json,
            history,
        };
        self.persist_history_transaction_locked(&current.meta.id, before, after)?;
        Ok(next_meta)
    }

    fn persist_history_transaction_locked(
        &self,
        id: &str,
        before: TransactionSide,
        after: TransactionSide,
    ) -> Result<(), StoreError> {
        let journal = HistoryJournal {
            version: HISTORY_VERSION,
            before,
            after,
        };
        let json = serde_json::to_string_pretty(&journal).map_err(|error| {
            StoreError::Corrupt(format!(
                "document history journal serialization failed: {error}"
            ))
        })?;
        self.write_atomic(&self.history_journal_path(id), &json)?;
        let result = self
            .write_side_locked(id, &journal.after)
            .and_then(|_| fs::remove_file(self.history_journal_path(id)).map_err(StoreError::from));
        if let Err(error) = result {
            self.recover_history_locked(id)?;
            let recovered = self.side_from_disk(id, self.read_history_locked(id)?)?;
            return if recovered == journal.after {
                Ok(())
            } else {
                Err(error)
            };
        }
        Ok(())
    }

    fn history_view(history: &DocumentHistory) -> HistoryView {
        let undo = history.undo().map(|entry| HistoryAction {
            kind: entry.kind,
            revision: entry.change.before.revision.clone(),
        });
        let redo = history.redo().map(|entry| HistoryAction {
            kind: entry.kind,
            revision: entry.change.after.revision.clone(),
        });
        HistoryView { undo, redo }
    }

    pub fn history_envelope(&self, id: &str) -> Result<HistoryEnvelope, StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let document = self.read(id)?;
        let history = self.read_history_locked(id)?;
        Ok(HistoryEnvelope {
            document,
            history: Self::history_view(&history),
        })
    }

    pub(crate) fn move_history<F>(
        &self,
        id: &str,
        direction: HistoryDirection,
        expected: &VersionToken,
        resolve_design_css: F,
    ) -> Result<HistoryEnvelope, StoreError>
    where
        F: Fn(&str) -> Result<String, StoreError>,
    {
        Self::check_id(id)?;
        self.ensure_editable(id)?;
        let guard = self.lock_doc(id);
        let _held = guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.recover_history_locked(id)?;
        let current = self.read(id)?;
        let current_token = VersionToken::derive(&current.meta, &current.body_html);
        if &current_token != expected {
            return Err(StoreError::VersionMismatch {
                current: Box::new(current_token),
            });
        }
        let history = self.read_history_locked(id)?;
        let mut next_history = history.clone();
        let snapshot = next_history.step(
            &DocumentState::new(current.body_html.clone(), current.meta.design.clone()),
            matches!(direction, HistoryDirection::Redo),
        )?;
        let mut next_meta = current.meta.clone();
        if !current.meta.inherited_locks.is_empty() {
            next_meta.inherited_locks = Self::verify_clone_locks(&current, &snapshot.body_html)?;
        }
        next_meta.design = snapshot.design.clone();
        next_meta.modified = now_rfc3339();
        let css = resolve_design_css(&next_meta.design)?;
        let before = self.side_from_disk(id, history.clone())?;
        let meta_json = serde_json::to_string_pretty(&next_meta).map_err(|error| {
            StoreError::Corrupt(format!("metadata serialization failed: {error}"))
        })?;
        let after = TransactionSide {
            document_html: render_standalone(&next_meta, &snapshot.body_html, &css),
            meta_json,
            history: next_history,
        };
        self.persist_history_transaction_locked(id, before, after)?;
        if crate::tools::state_json(&current.body_html)
            != crate::tools::state_json(&snapshot.body_html)
        {
            let dir = self.entry_times_dir();
            let mut times = crate::document_state::entered::load_file(&dir, id);
            times.raise_floor(crate::document_state::entered::now_ms());
            crate::document_state::entered::save_file(&dir, id, &times)?;
        }
        let document = self.read(id)?;
        let history = self.read_history_locked(id)?;
        Ok(HistoryEnvelope {
            document,
            history: Self::history_view(&history),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct WorkspaceFixture {
        styles: std::collections::BTreeMap<String, String>,
        example: String,
    }

    impl SnapshotContent for WorkspaceFixture {
        fn validate_history(&self) -> Result<(), StoreError> {
            if self.styles.is_empty() {
                return Err(StoreError::Corrupt("missing styles".into()));
            }
            Ok(())
        }
    }

    #[test]
    fn ut_pap_590_common_history_reverses_complete_workspace_once() {
        // CONFORMANCE: REQ-PAP-330 / UT-PAP-590
        // COUNTEREXAMPLE: one undo restores Aurora but leaves Editorial or the
        // shared example changed, or a failed reversal advances the cursor.
        let before = WorkspaceFixture {
            styles: [
                ("aurora".into(), "dark 16px".into()),
                ("editorial".into(), "light 18px".into()),
            ]
            .into(),
            example: "Original example".into(),
        };
        let after = WorkspaceFixture {
            styles: [
                ("aurora".into(), "dark 20px".into()),
                ("editorial".into(), "light 22px".into()),
            ]
            .into(),
            example: "Changed example".into(),
        };
        let mut history = ContentHistory::default();
        history.append(before.clone(), after.clone(), HistoryKind::Assistant);
        let encoded = serde_json::to_value(&history).unwrap();
        assert_eq!(encoded["version"], 1);
        assert_eq!(encoded["cursor"], 1);
        assert_eq!(encoded["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            encoded["entries"][0]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["after", "before", "kind"],
            "the workspace keeps its snapshot entry shape"
        );
        assert_eq!(
            encoded["entries"][0]["before"]["styles"]["aurora"],
            "dark 16px"
        );
        assert_eq!(
            encoded["entries"][0]["before"]["styles"]["editorial"],
            "light 18px"
        );
        assert_eq!(
            encoded["entries"][0]["before"]["example"],
            "Original example"
        );
        assert_eq!(
            encoded["entries"][0]["after"]["styles"]["aurora"],
            "dark 20px"
        );
        assert_eq!(
            encoded["entries"][0]["after"]["styles"]["editorial"],
            "light 22px"
        );
        assert_eq!(encoded["entries"][0]["after"]["example"], "Changed example");
        assert_eq!(encoded["entries"][0]["kind"], "assistant");
        let mut history: ContentHistory<WorkspaceFixture, HistoryKind> =
            serde_json::from_value(encoded).unwrap();
        assert!(history.step(&before, false).is_err());
        assert_eq!(history.cursor, 1);
        let undone = history.step(&after, false).unwrap();
        assert_eq!(undone.styles["aurora"], "dark 16px");
        assert_eq!(undone.styles["editorial"], "light 18px");
        assert_eq!(undone.example, "Original example");
        assert_eq!(history.cursor, 0);
        assert!(history.step(&before, false).is_err());
        assert_eq!(history.cursor, 0);
        assert_eq!(history.step(&before, true).unwrap(), after);
        assert_eq!(history.cursor, 1);
        assert!(history.step(&after, true).is_err());
        history.append(after.clone(), after.clone(), HistoryKind::Assistant);
        assert_eq!(history.entries.len(), 1);
        history.clear();
        assert_eq!(history.cursor, 0);
        assert!(history.undo().is_none());
        assert!(history.redo().is_none());
        let mut invalid = ContentHistory::<WorkspaceFixture, HistoryKind> {
            version: 255,
            ..Default::default()
        };
        assert!(invalid.step(&before, false).is_err());
        assert_eq!(invalid.cursor, 0);
    }

    fn state(body: &str, design: &str) -> DocumentState {
        DocumentState::new(body.into(), design.into())
    }

    fn snapshot(index: usize) -> DocumentState {
        state(&format!("<p>{index}</p>"), &format!("design-{index}"))
    }

    fn store() -> (tempfile::TempDir, DocumentStore, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = DocumentStore::new(dir.path().join("docs"), "a".repeat(64)).unwrap();
        let id = store.create("History", "signal", "body{}").unwrap().id;
        (dir, store, id)
    }

    /// Record `before → after`, then prove Redo reproduces `after` and Undo
    /// reproduces `before` exactly.
    fn round_trip(before: &DocumentState, after: &DocumentState) -> DocumentChange {
        let change = DocumentState::record(before, after).expect("a real change");
        DocumentState::validate_change(&change).unwrap();
        assert_eq!(&before.forward(&change).unwrap(), after, "redo");
        assert_eq!(&after.reverse(&change).unwrap(), before, "undo");
        change
    }

    #[test]
    fn ut_pap_742_history_stores_exact_reversible_changes() {
        // CONFORMANCE: REQ-PAP-209 / UT-PAP-742
        // COUNTEREXAMPLE: an entry stores the whole body, an off-by-one offset
        // corrupts text beside an edit, or a design-only change loses its design.
        let long = "<p data-papyrus-anchor=\"a\">Grüße, Ünïcødé ☃ text</p>".repeat(40);
        let fixtures = [
            ("<p>Hello</p>", "<p>Hello world</p>", "signal", "signal"),
            (
                "<p>Hello brave world</p>",
                "<p>Hello world</p>",
                "signal",
                "signal",
            ),
            (
                "<p>Hello world</p>",
                "<p>Hello there</p>",
                "signal",
                "signal",
            ),
            (
                "<p>one</p><p>two</p><p>three</p>",
                "<p>uno</p><p>two</p><p>tres</p>",
                "signal",
                "signal",
            ),
            (
                "<p>Grüße ☃ mit Ü</p>",
                "<p>Grüße ☂ mit Ö</p>",
                "signal",
                "signal",
            ),
            ("<p>ä</p>", "<p>ö</p>", "signal", "signal"),
            ("<p>end</p>", "<h1>Start</h1><p>end</p>", "signal", "signal"),
            (
                "<p>start</p>",
                "<p>start</p><p>Ende ☃</p>",
                "signal",
                "signal",
            ),
            (
                "<p>all of it</p>",
                "<ul><li>other</li></ul>",
                "signal",
                "signal",
            ),
            ("", "<p>first</p>", "signal", "signal"),
            ("<p>last</p>", "", "signal", "signal"),
            ("<p>same</p>", "<p>same</p>", "signal", "paper"),
            ("<p>Grüße</p>", "<p>Grüße!</p>", "signal", "paper"),
        ];
        for (before, after, before_design, after_design) in fixtures {
            let before = state(before, before_design);
            let after = state(after, after_design);
            let change = round_trip(&before, &after);
            assert_eq!(change.before.design, before_design);
            assert_eq!(change.after.design, after_design);
            assert_eq!(
                change.before.revision,
                binding(&before.body_html, before_design)
            );
            assert_eq!(
                change.after.revision,
                binding(&after.body_html, after_design)
            );
            if before.body_html == after.body_html {
                assert!(change.edits.is_empty(), "a design-only change has no edits");
            }
        }
        let edited = long
            .replacen("text", "words", 1)
            .replacen("Grüße", "Hallo", 1);
        let change = round_trip(&state(&long, "signal"), &state(&edited, "signal"));
        assert!(change.edits.len() >= 2, "separated ranges stay separate");

        // The stored JSON is the change only: no unchanged body text.
        let mut history = DocumentHistory::default();
        history.append(
            state(&long, "signal"),
            state(&edited, "signal"),
            HistoryKind::Direct,
        );
        let json = serde_json::to_value(&history).unwrap();
        assert_eq!(json["version"], 2);
        let entry = json["entries"][0].as_object().unwrap();
        assert_eq!(
            entry.keys().collect::<Vec<_>>(),
            ["after", "before", "edits", "kind"]
        );
        for side in ["before", "after"] {
            assert_eq!(
                entry[side].as_object().unwrap().keys().collect::<Vec<_>>(),
                ["design", "revision"]
            );
        }
        let edit = entry["edits"][0].as_object().unwrap();
        assert_eq!(
            edit.keys().collect::<Vec<_>>(),
            ["at", "inserted", "removed"]
        );
        assert!(json.to_string().len() < 1024, "{}", json.to_string().len());
        assert!(!json.to_string().contains("Ünïcødé"));

        // A 200 KB body edited by one word records an entry under 1 KB.
        let big = "<p data-papyrus-anchor=\"0123456789abcdef\">lorem ipsum dolor sit amet</p>"
            .repeat(2_800);
        assert!(big.len() > 200_000);
        let mut words = big.clone();
        let middle = words.len() / 2;
        let at = middle + words[middle..].find("dolor").unwrap();
        words.replace_range(at..at + 5, "color");
        let change = round_trip(&state(&big, "signal"), &state(&words, "signal"));
        assert!(serde_json::to_string(&change).unwrap().len() < 1024);
    }

    #[test]
    fn ut_pap_742_recorder_fallbacks_stay_exact() {
        // CONFORMANCE: REQ-PAP-209 / UT-PAP-742
        // COUNTEREXAMPLE: a diff that ran out of time stores an inexact change.
        let before = "<p>alpha beta gamma delta</p><p>one two three</p>".repeat(30);
        let after = before.replace("beta", "BETA").replace("three", "3");
        let expired = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let edits = text_edits(&before, &after, expired);
        assert_eq!(
            apply_edits(&before, &edits, false, |e| &e.removed, |e| &e.inserted).unwrap(),
            after
        );
        // Tokens never split a character or a tag.
        assert_eq!(
            tokens("<p class=\"x\">Grüße  ☃!</p>"),
            ["<p class=\"x\">", "Grüße", "  ", "☃", "!", "</p>"]
        );
        assert_eq!(tokens("<unterminated"), ["<unterminated"]);
        assert!(DocumentState::record(&state("<p>x</p>", "a"), &state("<p>x</p>", "a")).is_none());
    }

    #[test]
    fn ut_pap_236_history_is_unbounded_branching_and_ordered() {
        // CONFORMANCE: REQ-PAP-209 / UT-PAP-236
        // COUNTEREXAMPLE: redo survives divergence, entry 101 is dropped, or a
        // kind is lost.
        let kinds = [
            HistoryKind::Direct,
            HistoryKind::Assistant,
            HistoryKind::Image,
            HistoryKind::State,
            HistoryKind::Design,
            HistoryKind::Review,
        ];
        let mut history = DocumentHistory::default();
        for (index, kind) in kinds.into_iter().enumerate() {
            history.append(snapshot(index), snapshot(index + 1), kind);
        }
        assert_eq!(history.cursor, 6);
        assert_eq!(
            history
                .entries
                .iter()
                .map(|entry| entry.kind)
                .collect::<Vec<_>>(),
            kinds
        );
        let json = serde_json::to_value(&history).unwrap();
        assert_eq!(json["entries"][0]["kind"], "direct");
        assert_eq!(json["entries"][5]["kind"], "review");
        for forbidden in [
            "chat",
            "source",
            "permission",
            "review_decision",
            "publication",
            "delivery",
            "audit",
            "title",
        ] {
            assert!(!json.to_string().contains(forbidden));
        }

        history.cursor = 3;
        history.append(snapshot(3), snapshot(77), HistoryKind::Direct);
        assert_eq!(history.entries.len(), 4, "only the redo tail is discarded");
        assert_eq!(history.entries[3].change.after.design, "design-77");
        let mut current = snapshot(77);
        for index in 78..328 {
            history.append(current.clone(), snapshot(index), HistoryKind::Direct);
            current = snapshot(index);
        }
        assert_eq!(history.entries.len(), 254, "nothing is dropped");
        assert_eq!(history.cursor, 254);
        let before_noop = history.clone();
        history.append(current.clone(), current.clone(), HistoryKind::Assistant);
        assert_eq!(history, before_noop);
        history.validate().unwrap();

        // Every retained entry traverses back to the very first state and forward again.
        let mut walk = history.clone();
        let mut at = current.clone();
        while walk.undo().is_some() {
            at = walk.step(&at, false).unwrap();
        }
        assert_eq!(at, snapshot(0));
        assert!(matches!(
            walk.step(&at, false),
            Err(StoreError::HistoryUnavailable(_))
        ));
        while walk.redo().is_some() {
            at = walk.step(&at, true).unwrap();
        }
        assert_eq!(at, current);
        assert_eq!(walk.cursor, 254);
    }

    #[test]
    fn ut_pap_742_mismatched_or_malformed_changes_refuse_without_moving() {
        // CONFORMANCE: REQ-PAP-209 / UT-PAP-742
        // COUNTEREXAMPLE: a change that does not fit the current document is
        // applied anyway, or a refusal moves the cursor.
        let before = state("<p>Hello wide world</p>", "signal");
        let after = state("<p>Hello world!</p>", "signal");
        let mut history = DocumentHistory::default();
        history.append(before.clone(), after.clone(), HistoryKind::Direct);

        // Current content that is not the entry's after side.
        let mut refused = history.clone();
        assert!(matches!(
            refused.step(&state("<p>Hello world?</p>", "signal"), false),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(refused.cursor, 1);
        assert!(refused
            .step(&state("<p>Hello world!</p>", "paper"), false)
            .is_err());
        assert_eq!(refused.cursor, 1);

        let change = history.entries[0].change.clone();
        let tamper = |edit: &dyn Fn(&mut DocumentChange)| {
            let mut changed = change.clone();
            edit(&mut changed);
            changed
        };
        // Text not found at its offset, an offset past the end, an offset
        // splitting a character: each refuses when applied.
        for broken in [
            tamper(&|c| c.edits[0].inserted.push('x')),
            tamper(&|c| c.edits[0].at += 1),
            tamper(&|c| c.edits[0].at = 10_000),
        ] {
            assert!(after.reverse(&broken).is_err());
            assert!(before.forward(&broken).is_err());
        }
        let umlaut = state("<p>ä</p>", "signal");
        let split = DocumentChange {
            before: RevisionSide {
                design: "signal".into(),
                revision: umlaut.revision(),
            },
            after: RevisionSide {
                design: "signal".into(),
                revision: "other".into(),
            },
            edits: vec![TextEdit {
                at: 4,
                removed: String::new(),
                inserted: "x".into(),
            }],
        };
        assert!(umlaut.forward(&split).is_err(), "offset inside a character");

        // Structurally invalid changes are corrupt when history is read.
        let two = |first: usize, second: usize| {
            tamper(&|c| {
                c.edits = vec![
                    TextEdit {
                        at: first,
                        removed: "ab".into(),
                        inserted: "c".into(),
                    },
                    TextEdit {
                        at: second,
                        removed: "d".into(),
                        inserted: "e".into(),
                    },
                ];
            })
        };
        for broken in [
            two(5, 2),
            two(2, 3),
            two(2, 4),
            tamper(&|c| c.edits[0].inserted = c.edits[0].removed.clone()),
            tamper(&|c| c.after.revision = c.before.revision.clone()),
            tamper(&|c| c.edits.clear()),
        ] {
            assert!(
                DocumentState::validate_change(&broken).is_err(),
                "{broken:?}"
            );
            let mut stored = history.clone();
            stored.entries[0].change = broken;
            assert!(stored.validate().is_err());
            assert!(stored.step(&after, false).is_err());
            assert_eq!(stored.cursor, 1);
        }
        assert!(
            DocumentState::validate_change(&two(2, 5)).is_ok(),
            "separated edits"
        );

        let mut unknown = history.clone();
        unknown.version = 3;
        assert!(unknown.validate().is_err());
        let mut cursor = history.clone();
        cursor.cursor = 2;
        assert!(cursor.validate().is_err());
    }

    #[test]
    fn ut_pap_236_snapshot_format_history_and_journal_are_not_converted() {
        // CONFORMANCE: REQ-PAP-209 / UT-PAP-236
        // COUNTEREXAMPLE: a version-1 file is misread as changes, refused as
        // corrupt, or its journal loses the document side it protected.
        let (_dir, store, id) = store();
        let old_history = serde_json::json!({
            "version": 1,
            "cursor": 1,
            "entries": [{
                "before": {"body_html": "<p>old</p>", "design": "signal", "revision": "r1"},
                "after": {"body_html": "<p>new</p>", "design": "signal", "revision": "r2"},
                "kind": "direct"
            }]
        });
        store
            .write_atomic(&store.history_path(&id), &old_history.to_string())
            .unwrap();
        let envelope = store.history_envelope(&id).unwrap();
        assert_eq!(
            envelope.history,
            HistoryView {
                undo: None,
                redo: None
            }
        );

        let current = store.read(&id).unwrap();
        let mut meta = current.meta.clone();
        meta.design = "paper".into();
        let guard = store.lock_doc(&id);
        let _held = guard.lock().unwrap();
        store
            .commit_history_change_locked(
                &current,
                meta,
                "<p>first change</p>",
                "body{}",
                HistoryKind::Direct,
            )
            .unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(store.history_path(&id)).unwrap())
                .unwrap();
        assert_eq!(written["version"], 2);
        assert_eq!(written["cursor"], 1);
        assert_eq!(written["entries"].as_array().unwrap().len(), 1);

        // A version-1 journal: its document side is recovered, history is none.
        let html_before = std::fs::read_to_string(store.html_path(&id)).unwrap();
        let meta_before = std::fs::read_to_string(store.meta_path(&id)).unwrap();
        let old_journal = serde_json::json!({
            "version": 1,
            "before": {"document_html": html_before, "meta_json": meta_before, "history": old_history},
            "after": {"document_html": "<html>after</html>", "meta_json": "{\"after\":true}", "history": old_history}
        });
        store
            .write_atomic(&store.history_journal_path(&id), &old_journal.to_string())
            .unwrap();
        store.recover_history_locked(&id).unwrap();
        assert_eq!(
            std::fs::read_to_string(store.html_path(&id)).unwrap(),
            html_before
        );
        assert!(!store.history_journal_path(&id).exists());
        assert_eq!(
            store.read_history_locked(&id).unwrap(),
            DocumentHistory::default()
        );

        let unknown = serde_json::json!({"version": 9, "before": {}, "after": {}});
        store
            .write_atomic(&store.history_journal_path(&id), &unknown.to_string())
            .unwrap();
        assert!(matches!(
            store.recover_history_locked(&id),
            Err(StoreError::Corrupt(_))
        ));
    }

    #[test]
    fn ut_pap_236_journal_recovers_every_side() {
        // CONFORMANCE: REQ-PAP-209 / UT-PAP-236
        // COUNTEREXAMPLE: a split transaction stays split, or an unknown state
        // is guessed instead of refused.
        let (_dir, store, id) = store();
        let before_history = DocumentHistory::default();
        let before = store.side_from_disk(&id, before_history.clone()).unwrap();
        let mut after_meta: DocumentMeta = serde_json::from_str(&before.meta_json).unwrap();
        after_meta.design = "paper".into();
        after_meta.modified = now_rfc3339();
        let after_body = "<p data-papyrus-anchor=\"1111111111111111\">After</p>";
        let mut after_history = before_history;
        after_history.append(
            DocumentState::new(String::new(), "signal".into()),
            DocumentState::new(after_body.into(), "paper".into()),
            HistoryKind::Design,
        );
        let after = TransactionSide {
            document_html: render_standalone(&after_meta, after_body, "body{color:red}"),
            meta_json: serde_json::to_string_pretty(&after_meta).unwrap(),
            history: after_history.clone(),
        };
        let journal = HistoryJournal {
            version: HISTORY_VERSION,
            before: before.clone(),
            after: after.clone(),
        };
        let write_journal = || {
            store
                .write_atomic(
                    &store.history_journal_path(&id),
                    &serde_json::to_string_pretty(&journal).unwrap(),
                )
                .unwrap();
        };

        // A journal with a still-complete before side is abandoned cleanly.
        write_journal();
        store.recover_history(&id).unwrap();
        assert_eq!(
            store
                .side_from_disk(&id, DocumentHistory::default())
                .unwrap(),
            before
        );
        assert!(!store.history_journal_path(&id).exists());

        // A document already on the after side with history still before is
        // completed forward, never rolled back to an invented mixture.
        write_journal();
        store
            .write_atomic(&store.html_path(&id), &after.document_html)
            .unwrap();
        store.recover_history(&id).unwrap();
        let recovered = store.read(&id).unwrap();
        assert_eq!(recovered.body_html, after_body);
        assert_eq!(recovered.meta.design, "paper");
        assert_eq!(store.read_history_locked(&id).unwrap(), after_history);
        assert!(!store.history_journal_path(&id).exists());

        // A fully written after side only needs journal cleanup.
        write_journal();
        store.write_side_locked(&id, &after).unwrap();
        store.recover_history(&id).unwrap();
        assert_eq!(
            store.side_from_disk(&id, after_history.clone()).unwrap(),
            after
        );
        assert!(!store.history_journal_path(&id).exists());

        // History written ahead of a document that is wholly before recovers
        // backward to that document-selected side.
        store.write_side_locked(&id, &before).unwrap();
        write_journal();
        store.write_history_locked(&id, &after_history).unwrap();
        store.recover_history(&id).unwrap();
        assert_eq!(
            store
                .side_from_disk(&id, DocumentHistory::default())
                .unwrap(),
            before
        );
        assert!(!store.history_journal_path(&id).exists());

        write_journal();
        store
            .write_atomic(&store.html_path(&id), "not either side")
            .unwrap();
        assert!(matches!(
            store.recover_history(&id),
            Err(StoreError::Corrupt(_))
        ));
        assert!(
            store.history_journal_path(&id).exists(),
            "unknown state stays fail-closed"
        );
    }
}
