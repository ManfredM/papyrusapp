//! REQ-PAP-382 / DET-PAP-379 / DD-184 (issues #1484, #1515): what a
//! recipient enters into a received document — field state and their own
//! text in open text blocks — kept beside it and never inside it.
//!
//! A received document is signed bytes. Its own scripts still call
//! `papyrus.state.set`, and those writes must be answered and remembered, but
//! they can never reach the package, its received artifact or its proof. They
//! are stored here, one small JSON file per received document, and applied on
//! top of the signed state whenever the document is shown.
//!
//! Which writes are allowed is decided by the author's marks in the signed
//! body (`reader_access::open_slices`), read from the body this computer
//! stores.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::document_state::{apply_one, apply_operations, StateOperation};
use crate::document_store::repository::{EnteredOutcome, EnteredStateOp};
use crate::library_fs as fs;
use crate::reader_access::{open_slices, open_text_blocks, OpenSlices};

/// What a refused write tells the document's script (REQ-PAP-383).
pub const LOCKED_REASON: &str = "locked by the author";
/// Reader entries for one document may not grow past this.
pub const MAX_ENTRIES_BYTES: usize = 4 * 1024 * 1024;
/// One open text block's recipient text may not grow past this.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;

/// Which received document a set of entries belongs to. Entries follow the
/// author's document across signed versions, so the key is the author's
/// document identity, not this computer's package id.
#[derive(Debug, Clone)]
pub struct EntryKey {
    /// The author's node fingerprint and document id, or the local id for a
    /// package without pedigree.
    pub origin: String,
    /// The local package id, recorded for inspection.
    pub document_id: String,
    /// The content hash of the signed version currently stored.
    pub content_hash: String,
}

impl EntryKey {
    fn file_name(&self) -> String {
        let digest = Sha256::digest(self.origin.as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!("{hex}.json")
    }
}

/// REQ-PAP-382 / DET-PAP-379 / DET-PAP-445: derive the recipient-entries key
/// for a received library document package.
pub(crate) fn entry_key_for_document(document: &crate::store::Document) -> EntryKey {
    match &document.meta.pedigree {
        Some(pedigree) => EntryKey {
            origin: format!("{}/{}", pedigree.root.node, pedigree.root.document_id),
            document_id: document.meta.id.clone(),
            content_hash: pedigree.root.content_hash.clone(),
        },
        None => EntryKey {
            origin: document.meta.id.clone(),
            document_id: document.meta.id.clone(),
            content_hash: crate::ledger::content_hash(document.body_html.as_bytes()),
        },
    }
}

/// DET-PAP-445: derive the recipient-entries key for an Inbox artifact so
/// entries written from the companion match the imported library document.
pub(crate) fn entry_key_for_inbox(name: &str, bytes: &[u8]) -> EntryKey {
    match crate::ledger::proof::verify_presented(bytes).entry {
        Some(entry) => EntryKey {
            origin: format!("{}/{}", entry.author, entry.document_id),
            document_id: name.to_string(),
            content_hash: entry.content_hash,
        },
        None => EntryKey {
            origin: name.to_string(),
            document_id: name.to_string(),
            content_hash: crate::ledger::content_hash(bytes),
        },
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct EntryFile {
    version: u32,
    document_id: String,
    content_hash: String,
    /// Top-level slices the reader set, each holding its complete value.
    #[serde(default)]
    state: serde_json::Map<String, serde_json::Value>,
    /// Top-level slices the reader removed from the signed state.
    #[serde(default)]
    deleted: BTreeSet<String>,
    /// Issue #1515: the recipient's text, by the open text block's durable
    /// anchor. A file written before #1515 has none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    text: BTreeMap<String, String>,
}

#[derive(Debug)]
pub enum ReaderEntryError {
    Io(io::Error),
    /// The stored file cannot be read as entries. It is never replaced
    /// silently: the reader is told, and the file stays for inspection.
    Corrupt(String),
    /// The operations are malformed or cannot be applied.
    Invalid(String),
}

impl std::fmt::Display for ReaderEntryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReaderEntryError::Io(error) => write!(f, "reader entries could not be stored: {error}"),
            ReaderEntryError::Corrupt(what) => write!(f, "reader entries are unreadable: {what}"),
            ReaderEntryError::Invalid(what) => write!(f, "{what}"),
        }
    }
}

impl From<io::Error> for ReaderEntryError {
    fn from(error: io::Error) -> Self {
        ReaderEntryError::Io(error)
    }
}

/// The answer to one write.
#[derive(Debug, Clone, PartialEq)]
pub enum WriteOutcome {
    /// The effective state and the recipient's text after the write.
    Saved {
        state: serde_json::Value,
        text: BTreeMap<String, String>,
    },
    Refused(String),
}

/// The state and text a received document shows, and whether the recipient
/// entered any.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryView {
    pub state: serde_json::Value,
    pub text: BTreeMap<String, String>,
    pub entries: bool,
}

/// The signed state a body carries: its state element's object, or `{}`.
pub fn signed_state(body: &str) -> serde_json::Value {
    crate::tools::state_json(body)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.trim()).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()))
}

fn effective(signed: &serde_json::Value, file: &EntryFile) -> serde_json::Value {
    let mut object = signed.as_object().cloned().unwrap_or_default();
    for slice in &file.deleted {
        object.remove(slice);
    }
    for (slice, value) in &file.state {
        object.insert(slice.clone(), value.clone());
    }
    serde_json::Value::Object(object)
}

fn has_entries(file: &EntryFile) -> bool {
    !file.state.is_empty() || !file.deleted.is_empty() || !file.text.is_empty()
}

fn within_bound(file: &EntryFile) -> Result<(), WriteOutcome> {
    let size = serde_json::to_vec(file)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if size > MAX_ENTRIES_BYTES {
        return Err(WriteOutcome::Refused(format!(
            "your entries would be {size} bytes; this document keeps up to {MAX_ENTRIES_BYTES}"
        )));
    }
    Ok(())
}

/// One identity's reader entries.
pub struct ReaderEntries {
    dir: PathBuf,
    entry_times_dir: PathBuf,
    guard: Mutex<()>,
}

impl ReaderEntries {
    pub fn new(profile_dir: &Path) -> Self {
        ReaderEntries {
            dir: profile_dir.join("reader-entries"),
            entry_times_dir: profile_dir.join("entry-times"),
            guard: Mutex::new(()),
        }
    }

    fn path(&self, key: &EntryKey) -> PathBuf {
        self.dir.join(key.file_name())
    }

    fn load(&self, key: &EntryKey) -> Result<Option<EntryFile>, ReaderEntryError> {
        let path = self.path(key);
        if !fs::exists(&path)? {
            return Ok(None);
        }
        let bytes = fs::read(&path)?;
        let file: EntryFile = serde_json::from_slice(&bytes)
            .map_err(|error| ReaderEntryError::Corrupt(error.to_string()))?;
        if file.version != 1 {
            return Err(ReaderEntryError::Corrupt(format!(
                "unknown entries version {}",
                file.version
            )));
        }
        Ok(Some(file))
    }

    fn store(&self, key: &EntryKey, file: &EntryFile) -> Result<(), ReaderEntryError> {
        fs::create_dir_all(&self.dir)?;
        let path = self.path(key);
        let tmp = path.with_extension("tmp");
        let bytes = serde_json::to_vec(file)
            .map_err(|error| ReaderEntryError::Invalid(error.to_string()))?;
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Bring stored entries to the signed version now in `body`: when a newer
    /// version arrived, keep only the slices and text blocks still open in it.
    fn current(&self, key: &EntryKey, body: &str) -> Result<Option<EntryFile>, ReaderEntryError> {
        let Some(mut file) = self.load(key)? else {
            return Ok(None);
        };
        if file.content_hash != key.content_hash {
            let open = open_slices(body);
            file.state.retain(|slice, _| open.admits(slice));
            file.deleted.retain(|slice| open.admits(slice));
            if !file.text.is_empty() {
                let blocks = open_text_blocks(body);
                file.text.retain(|anchor, _| blocks.contains(anchor));
            }
            file.content_hash = key.content_hash.clone();
            file.document_id = key.document_id.clone();
            self.store(key, &file)?;
        }
        Ok(Some(file))
    }

    /// `GET`: the state the document shows.
    pub fn view(&self, key: &EntryKey, body: &str) -> Result<EntryView, ReaderEntryError> {
        let _guard = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let signed = signed_state(body);
        Ok(match self.current(key, body)? {
            Some(file) => EntryView {
                state: effective(&signed, &file),
                entries: has_entries(&file),
                text: file.text,
            },
            None => EntryView {
                state: signed,
                text: BTreeMap::new(),
                entries: false,
            },
        })
    }

    /// `POST`: apply one ordered batch, all or nothing.
    pub(crate) fn write(
        &self,
        key: &EntryKey,
        body: &str,
        operations: &[StateOperation],
    ) -> Result<WriteOutcome, ReaderEntryError> {
        if operations.is_empty() {
            return Err(ReaderEntryError::Invalid(
                "state update must contain at least one operation".into(),
            ));
        }
        for operation in operations {
            operation.validate().map_err(ReaderEntryError::Invalid)?;
        }
        let _guard = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let open: OpenSlices = open_slices(body);
        let touched: BTreeSet<String> =
            operations.iter().map(|op| op.first().to_string()).collect();
        if touched.iter().any(|slice| !open.admits(slice)) {
            return Ok(WriteOutcome::Refused(LOCKED_REASON.into()));
        }
        let signed = signed_state(body);
        let mut file = self.current(key, body)?.unwrap_or_else(|| EntryFile {
            version: 1,
            document_id: key.document_id.clone(),
            content_hash: key.content_hash.clone(),
            ..EntryFile::default()
        });
        let before = effective(&signed, &file);
        let after = match apply_operations(&before, operations) {
            Ok(after) => after,
            Err(reason) => return Ok(WriteOutcome::Refused(reason)),
        };
        let mut next = file.clone();
        for slice in &touched {
            match after.get(slice) {
                Some(value) => {
                    next.state.insert(slice.clone(), value.clone());
                    next.deleted.remove(slice);
                }
                None => {
                    next.state.remove(slice);
                    if signed.get(slice).is_some() {
                        next.deleted.insert(slice.clone());
                    }
                }
            }
        }
        if let Err(refused) = within_bound(&next) {
            return Ok(refused);
        }
        file = next;
        self.store(key, &file)?;
        let mut times =
            crate::document_state::entered::load_file(&self.entry_times_dir, &key.origin);
        let now = crate::document_state::entered::now_ms();
        for operation in operations {
            times.record(operation.path(), now, None);
        }
        crate::document_state::entered::save_file(&self.entry_times_dir, &key.origin, &times)?;
        Ok(WriteOutcome::Saved {
            state: effective(&signed, &file),
            text: file.text,
        })
    }

    /// REQ-PAP-432 / DET-PAP-445 (issue #1739): apply a companion entry batch
    /// per operation inside `self.guard`, ordered by entry age and subject to
    /// the author's open marks and the entries size bound.
    pub(crate) fn write_entered(
        &self,
        key: &EntryKey,
        body: &str,
        received_ms: u64,
        sent_ms: u64,
        ops: &[EnteredStateOp],
    ) -> Result<(Vec<EnteredOutcome>, bool), ReaderEntryError> {
        let _guard = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let open: OpenSlices = open_slices(body);
        let signed = signed_state(body);
        let mut working_file = self.current(key, body)?.unwrap_or_else(|| EntryFile {
            version: 1,
            document_id: key.document_id.clone(),
            content_hash: key.content_hash.clone(),
            ..EntryFile::default()
        });
        let mut working_state = effective(&signed, &working_file);
        let mut times =
            crate::document_state::entered::load_file(&self.entry_times_dir, &key.origin);
        let mut any_applied = false;
        let mut outcomes = Vec::with_capacity(ops.len());
        for op in ops {
            let placed = crate::document_state::entered::place(received_ms, sent_ms, op.entered_ms);
            match times.decide(op.state_op.path(), placed, Some(&op.id)) {
                crate::document_state::entered::Decision::Replay => {
                    outcomes.push(EnteredOutcome::saved(&op.id));
                }
                crate::document_state::entered::Decision::Superseded => {
                    outcomes.push(EnteredOutcome::superseded(&op.id));
                }
                crate::document_state::entered::Decision::Apply => {
                    let slice = op.state_op.first();
                    if !open.admits(slice) {
                        outcomes.push(EnteredOutcome::refused(&op.id, LOCKED_REASON));
                        continue;
                    }
                    let candidate_state = match apply_one(&working_state, &op.state_op) {
                        Ok(next) => next,
                        Err(reason) => {
                            outcomes.push(EnteredOutcome::refused(&op.id, reason));
                            continue;
                        }
                    };
                    let mut candidate_file = working_file.clone();
                    match candidate_state.get(slice) {
                        Some(value) => {
                            candidate_file
                                .state
                                .insert(slice.to_string(), value.clone());
                            candidate_file.deleted.remove(slice);
                        }
                        None => {
                            candidate_file.state.remove(slice);
                            if signed.get(slice).is_some() {
                                candidate_file.deleted.insert(slice.to_string());
                            }
                        }
                    }
                    if let Err(WriteOutcome::Refused(reason)) = within_bound(&candidate_file) {
                        outcomes.push(EnteredOutcome::refused(&op.id, reason));
                        continue;
                    }
                    working_state = candidate_state;
                    working_file = candidate_file;
                    times.record(op.state_op.path(), placed, Some(op.id.clone()));
                    any_applied = true;
                    outcomes.push(EnteredOutcome::saved(&op.id));
                }
            }
        }
        if any_applied {
            self.store(key, &working_file)?;
            crate::document_state::entered::save_file(&self.entry_times_dir, &key.origin, &times)?;
        }
        Ok((outcomes, any_applied))
    }

    /// `POST {text}` (issue #1515): set (`Some`) or remove (`None`) the
    /// recipient's text of open text blocks, all or nothing.
    pub fn write_text(
        &self,
        key: &EntryKey,
        body: &str,
        text: &BTreeMap<String, Option<String>>,
    ) -> Result<WriteOutcome, ReaderEntryError> {
        if text.is_empty() {
            return Err(ReaderEntryError::Invalid(
                "a text entry must name at least one block".into(),
            ));
        }
        for (anchor, value) in text {
            if !crate::tools::valid_anchor(anchor) {
                return Err(ReaderEntryError::Invalid(format!(
                    "'{anchor}' is not a part of this document"
                )));
            }
            if value.as_ref().is_some_and(|v| v.len() > MAX_TEXT_BYTES) {
                return Err(ReaderEntryError::Invalid(format!(
                    "a text entry keeps up to {MAX_TEXT_BYTES} bytes"
                )));
            }
        }
        let _guard = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let blocks = open_text_blocks(body);
        if text.keys().any(|anchor| !blocks.contains(anchor)) {
            return Ok(WriteOutcome::Refused(LOCKED_REASON.into()));
        }
        let signed = signed_state(body);
        let mut file = self.current(key, body)?.unwrap_or_else(|| EntryFile {
            version: 1,
            document_id: key.document_id.clone(),
            content_hash: key.content_hash.clone(),
            ..EntryFile::default()
        });
        for (anchor, value) in text {
            match value {
                Some(value) => {
                    file.text.insert(anchor.clone(), value.replace('\r', ""));
                }
                None => {
                    file.text.remove(anchor);
                }
            }
        }
        if let Err(refused) = within_bound(&file) {
            return Ok(refused);
        }
        if has_entries(&file) {
            self.store(key, &file)?;
        } else {
            let path = self.path(key);
            if fs::exists(&path)? {
                fs::remove_file(&path)?;
            }
        }
        Ok(WriteOutcome::Saved {
            state: effective(&signed, &file),
            text: file.text,
        })
    }

    /// `DELETE`: forget every entry; answers the signed state.
    pub fn clear(&self, key: &EntryKey, body: &str) -> Result<serde_json::Value, ReaderEntryError> {
        let _guard = self.guard.lock().unwrap_or_else(|p| p.into_inner());
        let path = self.path(key);
        if fs::exists(&path)? {
            fs::remove_file(&path)?;
        }
        let mut times =
            crate::document_state::entered::load_file(&self.entry_times_dir, &key.origin);
        times.raise_floor(crate::document_state::entered::now_ms());
        crate::document_state::entered::save_file(&self.entry_times_dir, &key.origin, &times)?;
        Ok(signed_state(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body(open: &str, state: serde_json::Value) -> String {
        format!(
            r#"<script type="application/json" data-papyrus-state>{state}</script>{open}<p>VAT 8.1 %</p>"#
        )
    }

    fn set(path: &[&str], value: serde_json::Value) -> StateOperation {
        StateOperation::Set {
            path: path.iter().map(|s| s.to_string()).collect(),
            value,
        }
    }

    fn delete(path: &[&str]) -> StateOperation {
        StateOperation::Delete {
            path: path.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn saved_state(state: serde_json::Value) -> WriteOutcome {
        WriteOutcome::Saved {
            state,
            text: BTreeMap::new(),
        }
    }

    fn key(hash: &str) -> EntryKey {
        EntryKey {
            origin: "author-node/doc-1".into(),
            document_id: "local-1".into(),
            content_hash: hash.into(),
        }
    }

    #[test]
    fn ut_pap_909_reader_entries_live_beside_the_document() {
        // CONFORMANCE: REQ-PAP-382 / UT-PAP-909
        // COUNTEREXAMPLE: a reader entry changes the received body, survives
        // Clear, or a locked slice is stored.
        let dir = tempfile::tempdir().unwrap();
        let store = ReaderEntries::new(dir.path());
        let signed = json!({"hours": {"layout": 12}, "vat": 8.1, "notes": "signed"});
        let v1 = body(
            r#"<td data-papyrus-open="hours notes">12</td>"#,
            signed.clone(),
        );
        let v1_before = v1.clone();

        // Nothing entered yet: the signed state, no entries.
        let view = store.view(&key("h1"), &v1).unwrap();
        assert_eq!(view.state, signed);
        assert!(!view.entries);

        // A nested set on an open slice keeps the rest of that slice.
        let saved = store
            .write(&key("h1"), &v1, &[set(&["hours", "proof"], json!(4))])
            .unwrap();
        let expected = json!({"hours": {"layout": 12, "proof": 4}, "vat": 8.1, "notes": "signed"});
        assert_eq!(saved, saved_state(expected.clone()));

        // A delete of a whole open slice hides the signed value.
        let saved = store.write(&key("h1"), &v1, &[delete(&["notes"])]).unwrap();
        assert_eq!(
            saved,
            saved_state(json!({"hours": {"layout": 12, "proof": 4}, "vat": 8.1}))
        );

        // One locked operation refuses the whole batch and stores nothing.
        let file = dir
            .path()
            .join("reader-entries")
            .join(key("h1").file_name());
        let stored = std::fs::read(&file).unwrap();
        let refused = store
            .write(
                &key("h1"),
                &v1,
                &[set(&["hours", "layout"], json!(1)), set(&["vat"], json!(0))],
            )
            .unwrap();
        assert_eq!(refused, WriteOutcome::Refused(LOCKED_REASON.into()));
        assert_eq!(std::fs::read(&file).unwrap(), stored, "refused batch wrote");

        // A fresh store over the same directory sees the same entries.
        let reopened = ReaderEntries::new(dir.path());
        let view = reopened.view(&key("h1"), &v1).unwrap();
        assert_eq!(
            view.state,
            json!({"hours": {"layout": 12, "proof": 4}, "vat": 8.1})
        );
        assert!(view.entries);

        // A newer signed version that closes `notes` keeps only `hours`.
        let v2 = body(r#"<td data-papyrus-open="hours">12</td>"#, signed.clone());
        let view = reopened.view(&key("h2"), &v2).unwrap();
        assert_eq!(
            view.state,
            json!({"hours": {"layout": 12, "proof": 4}, "vat": 8.1, "notes": "signed"})
        );
        let carried: EntryFile = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(carried.content_hash, "h2");
        assert!(carried.deleted.is_empty());

        // Clear returns the signed state and is idempotent.
        assert_eq!(reopened.clear(&key("h2"), &v2).unwrap(), signed);
        assert!(!file.exists());
        assert_eq!(reopened.clear(&key("h2"), &v2).unwrap(), signed);
        assert!(!reopened.view(&key("h2"), &v2).unwrap().entries);

        // A corrupt file is reported, never silently replaced.
        std::fs::write(&file, b"{not json").unwrap();
        assert!(matches!(
            reopened.write(&key("h2"), &v2, &[set(&["hours"], json!(1))]),
            Err(ReaderEntryError::Corrupt(_))
        ));
        assert_eq!(std::fs::read(&file).unwrap(), b"{not json");

        // The signed body itself is never touched.
        assert_eq!(v1, v1_before);
    }

    #[test]
    fn ut_pap_909_default_document_admits_every_slice_and_refuses_invalid_paths() {
        // CONFORMANCE: REQ-PAP-382 / UT-PAP-909
        // COUNTEREXAMPLE: an unmarked interactive document refuses its reader,
        // or an invalid path is stored.
        let dir = tempfile::tempdir().unwrap();
        let store = ReaderEntries::new(dir.path());
        let plain = body("<input name=a>", json!({}));
        assert_eq!(
            store
                .write(&key("h"), &plain, &[set(&["anything"], json!(true))])
                .unwrap(),
            saved_state(json!({"anything": true}))
        );
        assert!(matches!(
            store.write(&key("h"), &plain, &[set(&[""], json!(1))]),
            Err(ReaderEntryError::Invalid(_))
        ));
        assert!(matches!(
            store.write(&key("h"), &plain, &[]),
            Err(ReaderEntryError::Invalid(_))
        ));
        // Traversing a non-object is refused with the mutator's reason.
        let refused = store
            .write(&key("h"), &plain, &[set(&["anything", "deeper"], json!(1))])
            .unwrap();
        assert!(matches!(refused, WriteOutcome::Refused(reason) if reason.contains("non-object")));
    }

    /// A received questionnaire: the notes paragraph and both answer cells
    /// open, the questions fixed.
    fn questionnaire(lock_second: bool) -> String {
        let second = if lock_second {
            " data-papyrus-locked"
        } else {
            ""
        };
        format!(
            r#"<script type="application/json" data-papyrus-state>{{"hours":1}}</script>
<p data-papyrus-anchor="00000000000000a1">Fixed intro</p>
<p data-papyrus-open data-papyrus-anchor="00000000000000a2">Notes:</p>
<table data-papyrus-open data-papyrus-anchor="00000000000000a3"><tr>
<td data-papyrus-anchor="00000000000000a4">Q1</td>
<td data-papyrus-anchor="00000000000000a5"{second}>Yes</td></tr></table>"#
        )
    }

    fn text(entries: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        entries
            .iter()
            .map(|(a, v)| (a.to_string(), v.map(str::to_string)))
            .collect()
    }

    #[test]
    fn ut_pap_929_recipient_text_lives_beside_the_document() {
        // CONFORMANCE: REQ-PAP-382 / UT-PAP-929
        // COUNTEREXAMPLE: text for a locked block is stored, text survives
        // Clear, an older entries file is reported corrupt, or the signed
        // body changes.
        let dir = tempfile::tempdir().unwrap();
        let store = ReaderEntries::new(dir.path());
        let v1 = questionnaire(false);
        let v1_before = v1.clone();
        let file = dir
            .path()
            .join("reader-entries")
            .join(key("h1").file_name());

        // A text write for an open block: saved, carriage returns removed.
        let saved = store
            .write_text(
                &key("h1"),
                &v1,
                &text(&[("00000000000000a2", Some("Notes:\r\nToo short"))]),
            )
            .unwrap();
        let WriteOutcome::Saved {
            state,
            text: stored,
        } = saved
        else {
            panic!("refused")
        };
        assert_eq!(state, json!({"hours": 1}));
        assert_eq!(
            stored,
            [(
                "00000000000000a2".to_string(),
                "Notes:\nToo short".to_string()
            )]
            .into()
        );

        // One fixed block among open ones refuses all and writes nothing.
        let before = std::fs::read(&file).unwrap();
        let refused = store
            .write_text(
                &key("h1"),
                &v1,
                &text(&[
                    ("00000000000000a5", Some("No")),
                    ("00000000000000a1", Some("x")),
                ]),
            )
            .unwrap();
        assert_eq!(refused, WriteOutcome::Refused(LOCKED_REASON.into()));
        assert_eq!(std::fs::read(&file).unwrap(), before);
        // Invalid anchors and oversized values are invalid requests.
        assert!(matches!(
            store.write_text(&key("h1"), &v1, &text(&[("not-an-anchor", Some("x"))])),
            Err(ReaderEntryError::Invalid(_))
        ));
        let huge = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(matches!(
            store.write_text(
                &key("h1"),
                &v1,
                &text(&[("00000000000000a2", Some(huge.as_str()))])
            ),
            Err(ReaderEntryError::Invalid(_))
        ));
        assert!(matches!(
            store.write_text(&key("h1"), &v1, &BTreeMap::new()),
            Err(ReaderEntryError::Invalid(_))
        ));

        // Both answer cells, then a state write: all kept together.
        store
            .write_text(
                &key("h1"),
                &v1,
                &text(&[
                    ("00000000000000a4", Some("Q?")),
                    ("00000000000000a5", Some("No")),
                ]),
            )
            .unwrap();
        store
            .write(&key("h1"), &v1, &[set(&["hours"], json!(3))])
            .unwrap();
        let reopened = ReaderEntries::new(dir.path());
        let view = reopened.view(&key("h1"), &v1).unwrap();
        assert!(view.entries);
        assert_eq!(view.state, json!({"hours": 3}));
        assert_eq!(view.text.len(), 3);

        // null removes one block's text.
        reopened
            .write_text(&key("h1"), &v1, &text(&[("00000000000000a4", None)]))
            .unwrap();
        assert!(!reopened
            .view(&key("h1"), &v1)
            .unwrap()
            .text
            .contains_key("00000000000000a4"));

        // A newer signed version locks the second answer: only the notes
        // paragraph's text carries over.
        let v2 = questionnaire(true);
        let view = reopened.view(&key("h2"), &v2).unwrap();
        assert_eq!(
            view.text,
            [(
                "00000000000000a2".to_string(),
                "Notes:\nToo short".to_string()
            )]
            .into()
        );

        // Clear removes text and state together.
        assert_eq!(
            reopened.clear(&key("h2"), &v2).unwrap(),
            json!({"hours": 1})
        );
        let view = reopened.view(&key("h2"), &v2).unwrap();
        assert!(!view.entries && view.text.is_empty());

        // A file written before #1515 has no text and still reads.
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            br#"{"version":1,"document_id":"local-1","content_hash":"h2","state":{"hours":7},"deleted":[]}"#,
        )
        .unwrap();
        let view = reopened.view(&key("h2"), &v2).unwrap();
        assert_eq!(view.state, json!({"hours": 7}));
        assert!(view.text.is_empty() && view.entries);

        assert_eq!(v1, v1_before, "the signed body is never touched");
    }
}
