//! REQ-PAP-346 / DET-PAP-341: bounded publication and authenticated ledger lookup.
use super::*;
use crate::protected_library::{
    path_index::{bytes_digest, Deferred, NodeStore, PathIndex},
    Entry,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Head {
    schema: u32,
    author: String,
    pub(super) count: u64,
    pub(super) tip: String,
    root: Option<String>,
    signature: String,
}
impl Head {
    fn payload(&self) -> Result<Vec<u8>, LedgerError> {
        let mut unsigned = self.clone();
        unsigned.signature.clear();
        let mut bytes = b"papyrus-signed-ledger-head-v1\n".to_vec();
        bytes.extend(serde_json::to_vec(&unsigned).map_err(corrupt)?);
        Ok(bytes)
    }
    fn verify(&self) -> Result<(), LedgerError> {
        if self.schema != 1
            || (self.count == 0) != self.root.is_none()
            || (self.count == 0 && self.tip != GENESIS_HASH)
        {
            return Err(corrupt("invalid selected ledger head"));
        }
        let key: [u8; 32] = hex_decode(&self.author)?
            .try_into()
            .map_err(|_| corrupt("ledger author length"))?;
        let signature = Signature::from_slice(&hex_decode(&self.signature)?).map_err(corrupt)?;
        VerifyingKey::from_bytes(&key)
            .map_err(corrupt)?
            .verify(&self.payload()?, &signature)
            .map_err(corrupt)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub(super) entry: LedgerEntry,
    pub(super) document_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) previous_index: Option<u64>,
}

pub(super) struct Storage {
    root: PathBuf,
}
fn corrupt(error: impl std::fmt::Display) -> LedgerError {
    LedgerError::Corrupt(error.to_string())
}
fn ordinal_key(index: u64) -> String {
    format!("entries/{index:016x}")
}
fn document_key(id: &str) -> String {
    format!("documents/{}", hex_encode(id.as_bytes()))
}
fn doc_version_key(id: &str, version: u64) -> String {
    format!("doc-versions/{}/{version:016x}", hex_encode(id.as_bytes()))
}

#[cfg(test)]
#[derive(Default, Clone, Copy, Debug)]
struct Work {
    reads: usize,
    writes: usize,
}
#[cfg(test)]
thread_local! { static WORK: std::cell::Cell<Work> = const { std::cell::Cell::new(Work { reads: 0, writes: 0 }) }; }
fn read(path: &Path) -> Result<Vec<u8>, LedgerError> {
    #[cfg(test)]
    WORK.with(|cell| {
        let mut value = cell.get();
        value.reads += 1;
        cell.set(value);
    });
    fs::read(path).map_err(Into::into)
}
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), LedgerError> {
    #[cfg(test)]
    WORK.with(|cell| {
        let mut value = cell.get();
        value.writes += 1;
        cell.set(value);
    });
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, bytes)?;
    // Bytes were enrolled through library_fs; these opens only establish durability.
    crate::library_fs::sync_path_unwrapped(&temporary)?;
    fs::rename(&temporary, path)?;
    crate::library_fs::sync_path_unwrapped(
        path.parent().ok_or_else(|| corrupt("ledger path parent"))?,
    )?;
    Ok(())
}
struct Nodes<'a>(&'a Storage);
impl NodeStore for Nodes<'_> {
    fn load(&mut self, digest: &str) -> Result<Vec<u8>, String> {
        read(&self.0.root.join("nodes").join(digest)).map_err(|e| e.to_string())
    }
    fn save(&mut self, digest: &str, bytes: &[u8]) -> Result<(), String> {
        self.0
            .immutable("nodes", digest, bytes)
            .map_err(|e| e.to_string())
    }
}
impl Storage {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn selection_path(&self) -> PathBuf {
        self.root.with_extension("selected")
    }
    fn selection(&self) -> Result<Option<Head>, LedgerError> {
        match read(&self.selection_path()) {
            Ok(bytes) => {
                let selected: Head = serde_json::from_slice(&bytes).map_err(corrupt)?;
                selected.verify()?;
                Ok(Some(selected))
            }
            Err(LedgerError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    fn pin_selection(&self, head: &Head) -> Result<(), LedgerError> {
        if let Some(selected) = self.selection()? {
            if selected.author != head.author {
                return Err(corrupt("ledger selector belongs to another identity"));
            }
            return Ok(());
        }
        write_atomic(
            &self.selection_path(),
            &serde_json::to_vec(head).map_err(corrupt)?,
        )
    }
    pub(super) fn head(&self) -> Result<Option<Head>, LedgerError> {
        let selected = self.selection()?;
        match read(&self.root.join("HEAD")) {
            Ok(bytes) => {
                let head: Head = serde_json::from_slice(&bytes).map_err(corrupt)?;
                head.verify()?;
                if selected
                    .as_ref()
                    .is_some_and(|selected| selected.author != head.author)
                {
                    return Err(corrupt("ledger selector belongs to another identity"));
                }
                Ok(Some(head))
            }
            Err(LedgerError::Io(error))
                if error.kind() == io::ErrorKind::NotFound
                    && selected.is_none()
                    && !fs::exists(&self.root)? =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
    fn immutable(&self, kind: &str, digest: &str, bytes: &[u8]) -> Result<(), LedgerError> {
        let path = self.root.join(kind).join(digest);
        match read(&path) {
            Ok(existing) if existing == bytes => Ok(()),
            Ok(_) => Err(corrupt("immutable ledger object changed")),
            Err(LedgerError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                write_atomic(&path, bytes)
            }
            Err(error) => Err(error),
        }
    }
    fn store_record(&self, record: &Record) -> Result<Entry, LedgerError> {
        let bytes = serde_json::to_vec(record).map_err(corrupt)?;
        let digest = bytes_digest(&bytes);
        self.immutable("objects", &digest, &bytes)?;
        Ok(Entry {
            path: ordinal_key(record.entry.index),
            role: "ledger-record".into(),
            length: bytes.len() as u64,
            sha256: digest,
        })
    }
    fn record(&self, head: &Head, key: &str) -> Result<Option<Record>, LedgerError> {
        let mut nodes = Nodes(self);
        let Some(entry) = PathIndex::new(&mut nodes)
            .get(head.root.as_deref(), key)
            .map_err(corrupt)?
        else {
            return Ok(None);
        };
        if entry.role != "ledger-record" {
            return Err(corrupt("invalid ledger record role"));
        }
        let bytes = read(&self.root.join("objects").join(&entry.sha256))?;
        if bytes.len() as u64 != entry.length || bytes_digest(&bytes) != entry.sha256 {
            return Err(corrupt("ledger record digest mismatch"));
        }
        let record: Record = serde_json::from_slice(&bytes).map_err(corrupt)?;
        if record.entry.index >= head.count
            || record.entry.author != head.author
            || record
                .entry
                .document_version
                .is_some_and(|version| version != record.document_version)
        {
            return Err(corrupt("ledger record disagrees with selected head"));
        }
        verify_signature(&record.entry)?;
        Ok(Some(record))
    }
    pub(super) fn latest(&self, head: &Head, id: &str) -> Result<Option<Record>, LedgerError> {
        let record = self.record(head, &document_key(id))?;
        if record
            .as_ref()
            .is_some_and(|record| record.entry.document_id != id)
        {
            return Err(corrupt("wrong document in ledger index"));
        }
        Ok(record)
    }
    pub(super) fn ordinal(&self, head: &Head, index: u64) -> Result<Record, LedgerError> {
        let record = self
            .record(head, &ordinal_key(index))?
            .ok_or(LedgerError::NotRecorded)?;
        if record.entry.index != index {
            return Err(corrupt("wrong ledger ordinal"));
        }
        Ok(record)
    }
    pub(super) fn verified_latest(
        &self,
        head: &Head,
        id: &str,
    ) -> Result<Option<Record>, LedgerError> {
        let tip = if head.count > 0 {
            let tip = self.ordinal(head, head.count - 1)?;
            if tip.entry.entry_hash() != head.tip {
                return Err(corrupt("ledger tip differs from selected authority"));
            }
            Some(tip)
        } else {
            None
        };
        let Some(record) = self.latest(head, id)? else {
            return Ok(None);
        };
        let ordinal = if record.entry.index + 1 == head.count {
            tip.ok_or_else(|| corrupt("missing ledger tip"))?
        } else {
            self.ordinal(head, record.entry.index)?
        };
        if ordinal.entry != record.entry || ordinal.document_version != record.document_version {
            return Err(corrupt("latest ledger record differs from ordinal record"));
        }
        let previous = if record.entry.index == 0 {
            GENESIS_HASH.into()
        } else {
            self.ordinal(head, record.entry.index - 1)?
                .entry
                .entry_hash()
        };
        if record.entry.prev_hash != previous {
            return Err(LedgerError::BrokenChain {
                index: record.entry.index,
            });
        }
        Ok(Some(record))
    }
    pub(super) fn versions_for(&self, head: &Head, id: &str) -> Result<Vec<Record>, LedgerError> {
        if head.count == 0 {
            return Ok(Vec::new());
        }
        let tip = self.ordinal(head, head.count - 1)?;
        if tip.entry.entry_hash() != head.tip {
            return Err(corrupt("ledger tip differs from selected authority"));
        }
        let Some(latest) = self.latest(head, id)? else {
            return Ok(Vec::new());
        };
        let mut current = if latest.entry.index + 1 == head.count {
            tip
        } else {
            self.ordinal(head, latest.entry.index)?
        };
        if current.entry != latest.entry || current.document_version != latest.document_version {
            return Err(corrupt("latest ledger record differs from ordinal record"));
        }
        let mut records = vec![current.clone()];
        while let Some(prev_index) = current.previous_index {
            if prev_index >= current.entry.index {
                return Err(corrupt("document version link does not decrease"));
            }
            let prev = self.ordinal(head, prev_index)?;
            if prev.entry.document_id != id || prev.document_version >= current.document_version {
                return Err(corrupt(
                    "document version link points to invalid predecessor",
                ));
            }
            records.push(prev.clone());
            current = prev;
        }
        // Pre-upgrade segmented ledgers have no `previous_index` or `doc-versions/` key.
        if current.previous_index.is_none()
            && current.entry.index > 0
            && current.document_version > 0
            && self
                .record(head, &doc_version_key(id, current.document_version))?
                .is_none()
        {
            for index in (0..current.entry.index).rev() {
                let candidate = self.ordinal(head, index)?;
                if candidate.entry.document_id == id {
                    if candidate.document_version >= current.document_version {
                        return Err(corrupt("document version sequence is invalid"));
                    }
                    records.push(candidate.clone());
                    current = candidate;
                }
            }
        }
        records.reverse();
        Ok(records)
    }
    pub(super) fn version(
        &self,
        head: &Head,
        id: &str,
        version: u64,
    ) -> Result<Option<Record>, LedgerError> {
        if head.count == 0 {
            return Ok(None);
        }
        let tip = self.ordinal(head, head.count - 1)?;
        if tip.entry.entry_hash() != head.tip {
            return Err(corrupt("ledger tip differs from selected authority"));
        }
        if let Some(record) = self.record(head, &doc_version_key(id, version))? {
            if record.entry.document_id != id || record.document_version != version {
                return Err(corrupt("wrong document version in ledger index"));
            }
            let ordinal = if record.entry.index + 1 == head.count {
                tip
            } else {
                self.ordinal(head, record.entry.index)?
            };
            if ordinal.entry != record.entry || ordinal.document_version != record.document_version
            {
                return Err(corrupt(
                    "versioned ledger record differs from ordinal record",
                ));
            }
            return Ok(Some(record));
        }
        Ok(self
            .versions_for(head, id)?
            .into_iter()
            .find(|record| record.document_version == version))
    }
    pub(super) fn all(&self, head: &Head) -> Result<Vec<LedgerEntry>, LedgerError> {
        let mut entries = Vec::new();
        for index in 0..head.count {
            entries.push(self.ordinal(head, index)?.entry);
        }
        verify_chain(&entries)?;
        if entries
            .last()
            .map(LedgerEntry::entry_hash)
            .unwrap_or_else(|| GENESIS_HASH.into())
            != head.tip
        {
            return Err(corrupt("ledger tip differs from exported chain"));
        }
        Ok(entries)
    }
    fn select(&self, identity: &NodeIdentity, mut head: Head) -> Result<(), LedgerError> {
        head.signature = hex_encode(&identity.sign(&head.payload()?).to_bytes());
        write_atomic(
            &self.root.join("HEAD"),
            &serde_json::to_vec(&head).map_err(corrupt)?,
        )
    }
    pub(super) fn ensure(
        &self,
        identity: &NodeIdentity,
        legacy: impl FnOnce() -> Result<Vec<LedgerEntry>, LedgerError>,
    ) -> Result<Head, LedgerError> {
        if let Some(head) = self.head()? {
            if head.author != identity.fingerprint() {
                return Err(corrupt("ledger belongs to another signing identity"));
            }
            self.pin_selection(&head)?;
            return Ok(head);
        }
        let entries = legacy()?;
        verify_chain(&entries)?;
        if entries
            .iter()
            .any(|entry| entry.author != identity.fingerprint())
        {
            return Err(corrupt("legacy ledger belongs to another signing identity"));
        }
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(corrupt)?;
        let stage = Self::new(
            self.root
                .with_extension(format!("migration-{}", hex_encode(&nonce))),
        );
        fs::create_dir_all(stage.root.join("objects"))?;
        fs::create_dir_all(stage.root.join("nodes"))?;
        let result = (|| {
            let mut indexed = BTreeMap::new();
            let mut versions = BTreeMap::<String, u64>::new();
            let mut previous_indices = BTreeMap::<String, u64>::new();
            for (index, entry) in entries.iter().enumerate() {
                if entry.index != index as u64 {
                    return Err(corrupt("legacy ledger ordinal is not contiguous"));
                }
                let version = versions.entry(entry.document_id.clone()).or_default();
                if entry
                    .document_version
                    .is_some_and(|value| value != *version)
                {
                    return Err(corrupt("legacy document version sequence is invalid"));
                }
                let previous_index =
                    previous_indices.insert(entry.document_id.clone(), entry.index);
                let record = Record {
                    entry: entry.clone(),
                    document_version: *version,
                    previous_index,
                };
                *version += 1;
                let mut mapping = stage.store_record(&record)?;
                indexed.insert(mapping.path.clone(), mapping.clone());
                mapping.path = document_key(&entry.document_id);
                indexed.insert(mapping.path.clone(), mapping.clone());
                mapping.path = doc_version_key(&entry.document_id, record.document_version);
                indexed.insert(mapping.path.clone(), mapping);
            }
            let mut nodes = Nodes(&stage);
            let root = PathIndex::new(&mut nodes)
                .build(indexed.into_values().collect())
                .map_err(corrupt)?;
            let head = Head {
                schema: 1,
                author: identity.fingerprint(),
                count: entries.len() as u64,
                tip: entries
                    .last()
                    .map(LedgerEntry::entry_hash)
                    .unwrap_or_else(|| GENESIS_HASH.into()),
                root,
                signature: String::new(),
            };
            stage.select(identity, head)?;
            fs::rename(&stage.root, &self.root)?;
            crate::library_fs::sync_path_unwrapped(
                self.root
                    .parent()
                    .ok_or_else(|| corrupt("ledger root parent"))?,
            )?;
            let head = self
                .head()?
                .ok_or_else(|| corrupt("ledger migration did not select a head"))?;
            self.pin_selection(&head)?;
            Ok(head)
        })();
        if stage.root.exists() {
            let _ = fs::remove_dir_all(&stage.root);
        }
        result
    }
    pub(super) fn append(
        &self,
        identity: &NodeIdentity,
        previous: &Head,
        entry: &LedgerEntry,
        document_version: u64,
    ) -> Result<(), LedgerError> {
        if previous.author != identity.fingerprint()
            || entry.index != previous.count
            || entry.prev_hash != previous.tip
        {
            return Err(corrupt("ledger append does not extend selected head"));
        }
        let previous_index = self
            .latest(previous, &entry.document_id)?
            .map(|record| record.entry.index);
        let mut mapping = self.store_record(&Record {
            entry: entry.clone(),
            document_version,
            previous_index,
        })?;
        let mut nodes = Nodes(self);
        let mut deferred = Deferred::new(&mut nodes);
        let root = PathIndex::new(&mut deferred)
            .set(
                previous.root.as_deref(),
                &mapping.path.clone(),
                Some(mapping.clone()),
            )
            .map_err(corrupt)?;
        mapping.path = document_key(&entry.document_id);
        let root = PathIndex::new(&mut deferred)
            .set(
                root.as_deref(),
                &mapping.path.clone(),
                Some(mapping.clone()),
            )
            .map_err(corrupt)?;
        mapping.path = doc_version_key(&entry.document_id, document_version);
        let root = PathIndex::new(&mut deferred)
            .set(root.as_deref(), &mapping.path.clone(), Some(mapping))
            .map_err(corrupt)?;
        deferred.persist(root.as_deref()).map_err(corrupt)?;
        self.select(
            identity,
            Head {
                schema: 1,
                author: previous.author.clone(),
                count: previous
                    .count
                    .checked_add(1)
                    .ok_or_else(|| corrupt("ledger length overflow"))?,
                tip: entry.entry_hash(),
                root,
                signature: String::new(),
            },
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    fn setup() -> (tempfile::TempDir, Ledger, NodeIdentity) {
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        let ledger = Ledger::new(dir.path().join("ledger.jsonl"));
        (dir, ledger, identity)
    }
    #[test]
    fn ut_pap_628_indexed_ledger_bounds_and_legacy_compatibility() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a lookup or publication scans all old records, rewrites
        // JSONL, changes signed history, loses legacy ordinals or exposes orphans.
        let mut observations = Vec::new();
        for count in [8, 1024] {
            let last = (count - 1) / 257 * 257;
            let version = (last / 257) as u64;
            let (directory, ledger, identity) = setup();
            let mut entries = Vec::new();
            for index in 0..count as u64 {
                let mut entry = LedgerEntry {
                    index,
                    document_version: None,
                    document_id: format!("document-{}", index % 257),
                    prev_hash: entries
                        .last()
                        .map(LedgerEntry::entry_hash)
                        .unwrap_or_else(|| GENESIS_HASH.into()),
                    content_hash: content_hash(b"body"),
                    author: identity.fingerprint(),
                    timestamp: "2026-09-20T00:00:00Z".into(),
                    peer: None,
                    signature: String::new(),
                    schema: None,
                    alg: None,
                    pq_author: None,
                    pq_signature: None,
                };
                entry.signature = hex_encode(&identity.sign(&entry.signing_payload()).to_bytes());
                entries.push(entry);
            }
            let legacy = entries
                .iter()
                .map(|entry| serde_json::to_string(entry).unwrap() + "\n")
                .collect::<String>();
            fs::write(&ledger.path, &legacy).unwrap();
            let identity = Arc::new(identity);
            let ledger = Ledger::for_identity(ledger.path.clone(), identity.clone());
            assert!(!ledger.segmented().root.exists());
            assert_eq!(
                ledger.latest_for("document-0").unwrap(),
                Some(entries[last].clone())
            );
            assert_eq!(fs::read_to_string(&ledger.path).unwrap(), legacy);
            assert_eq!(ledger.read_all().unwrap(), entries);
            assert_eq!(ledger.version_for_entry(&entries[last]).unwrap(), version);
            // Removing the retained legacy source proves no ordinary read depends on it.
            fs::rename(&ledger.path, directory.path().join("legacy-recovery.jsonl")).unwrap();
            let reopened = Ledger::new(ledger.path.clone());
            WORK.with(|work| work.set(Work::default()));
            assert_eq!(
                reopened.latest_for("document-0").unwrap(),
                Some(entries[last].clone())
            );
            let lookup = WORK.with(|work| work.get());
            WORK.with(|work| work.set(Work::default()));
            assert_eq!(
                reopened.entry_at(last as u64).unwrap(),
                Some(entries[last].clone())
            );
            assert_eq!(reopened.entry_at(count as u64).unwrap(), None);
            let ordinal = WORK.with(|work| work.get());
            assert!(ordinal.reads < 26, "{ordinal:?}");
            assert_eq!(ordinal.writes, 0);
            assert!(lookup.reads < 25, "{lookup:?}");
            assert_eq!(lookup.writes, 0);
            WORK.with(|work| work.set(Work::default()));
            let next = reopened
                .record(
                    &identity,
                    "document-0",
                    b"next",
                    "2026-09-20T01:00:00Z".into(),
                )
                .unwrap();
            let append = WORK.with(|work| work.get());
            assert!(append.reads < 150 && append.writes < 40, "{append:?}");
            assert_eq!(next.index, count as u64);
            assert_eq!(next.document_version, Some(version + 1));
            assert_eq!(next.prev_hash, entries.last().unwrap().entry_hash());
            assert_eq!(next.author, identity.fingerprint());
            assert_eq!(next.document_id, "document-0");
            assert_eq!(next.content_hash, content_hash(b"next"));
            assert_eq!(next.timestamp, "2026-09-20T01:00:00Z");
            assert_eq!(next.peer, None);
            assert!(verify_document(b"next", &next).is_ok());
            entries.push(next);
            assert_eq!(reopened.read_all().unwrap(), entries);
            assert!(verify_chain(&entries).is_ok());
            assert!(!ledger.path.exists());
            eprintln!("ledger scale count={count} lookup={lookup:?} append={append:?}");
            observations.push((lookup, append));
        }
        assert!(
            observations[1].0.reads <= observations[0].0.reads + 16,
            "{observations:?}"
        );
        assert!(
            observations[1].1.writes <= observations[0].1.writes + 32,
            "{observations:?}"
        );
    }
    #[test]
    fn ut_pap_628_verified_latest_is_bounded_at_ten_thousand_publications() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: opening one document traverses unrelated signed
        // history, loses legacy version fields, writes, or returns a stale append.
        let mut costs = Vec::new();
        for count in [100, 10_000] {
            let (_directory, ledger, identity) = setup();
            let mut entries: Vec<LedgerEntry> = Vec::new();
            for index in 0..count {
                let mut entry = LedgerEntry {
                    index,
                    document_version: None,
                    document_id: format!("document-{index}"),
                    prev_hash: entries
                        .last()
                        .map(LedgerEntry::entry_hash)
                        .unwrap_or_else(|| GENESIS_HASH.into()),
                    content_hash: content_hash(b"body"),
                    author: identity.fingerprint(),
                    timestamp: "2026-09-21T00:00:00Z".into(),
                    peer: None,
                    signature: String::new(),
                    schema: None,
                    alg: None,
                    pq_author: None,
                    pq_signature: None,
                };
                entry.signature = hex_encode(&identity.sign(&entry.signing_payload()).to_bytes());
                entries.push(entry);
            }
            let original = entries
                .iter()
                .map(|e| serde_json::to_string(e).unwrap() + "\n")
                .collect::<String>();
            fs::write(&ledger.path, &original).unwrap();
            ledger.prepare(&identity).unwrap();
            let reader = Ledger::for_identity(ledger.path.clone(), Arc::new(identity));
            WORK.with(|work| work.set(Work::default()));
            for _ in 0..2 {
                for index in [0, count / 2, count - 1] {
                    assert_eq!(
                        reader
                            .verified_latest_for(&format!("document-{index}"))
                            .unwrap(),
                        Some((entries[index as usize].clone(), 0))
                    );
                }
                assert_eq!(reader.verified_latest_for("missing").unwrap(), None);
            }
            let cost = WORK.with(|work| work.get());
            assert_eq!(cost.writes, 0);
            assert!(cost.reads < 400, "{cost:?}");
            costs.push(cost.reads);
            let next = reader
                .record(
                    reader.migration_identity.as_ref().unwrap(),
                    "document-0",
                    b"next",
                    "now".into(),
                )
                .unwrap();
            WORK.with(|work| work.set(Work::default()));
            assert_eq!(
                reader.verified_latest_for("document-0").unwrap(),
                Some((next, 1))
            );
            let appended = WORK.with(|work| work.get());
            assert_eq!(appended.writes, 0);
            assert!(appended.reads < 60, "{appended:?}");
            assert_eq!(fs::read_to_string(&ledger.path).unwrap(), original);
            eprintln!(
                "verified ledger count={count} eight lookups={cost:?}, after append={appended:?}"
            );
        }
        // Eight operations, each allowed at most 32 extra node reads as
        // the authenticated radix paths deepen; never a history-sized scan.
        assert!(costs[1] <= costs[0] + 8 * 32, "{costs:?}");
    }

    #[test]
    fn ut_pap_628_verified_latest_keeps_snapshot_and_legacy_version_agreement() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a head change mixes the returned entry/version,
        // or unsigned legacy version metadata disagrees across index mappings.
        let (_directory, ledger, identity) = setup();
        assert_eq!(ledger.verified_latest_for("a").unwrap(), None);
        let mut entry = LedgerEntry {
            index: 0,
            document_version: None,
            document_id: "a".into(),
            prev_hash: GENESIS_HASH.into(),
            content_hash: content_hash(b"a"),
            author: identity.fingerprint(),
            timestamp: "t".into(),
            peer: None,
            signature: String::new(),
            schema: None,
            alg: None,
            pq_author: None,
            pq_signature: None,
        };
        entry.signature = hex_encode(&identity.sign(&entry.signing_payload()).to_bytes());
        fs::write(&ledger.path, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert_eq!(
            ledger.verified_latest_for("a").unwrap(),
            Some((entry.clone(), 0))
        );
        ledger.prepare(&identity).unwrap();
        let storage = ledger.segmented();
        let head = storage.head().unwrap().unwrap();
        ledger.record(&identity, "a", b"next", "t2".into()).unwrap();
        let old = storage.verified_latest(&head, "a").unwrap().unwrap();
        assert_eq!(old.entry, entry);
        assert_eq!(old.document_version, 0);
        let mut invalid = head.clone();
        let mut mapping = storage
            .store_record(&Record {
                entry,
                document_version: 99,
                previous_index: None,
            })
            .unwrap();
        mapping.path = document_key("a");
        invalid.root = PathIndex::new(&mut Nodes(&storage))
            .set(
                invalid.root.as_deref(),
                &mapping.path.clone(),
                Some(mapping),
            )
            .unwrap();
        storage.select(&identity, invalid).unwrap();
        assert!(ledger.verified_latest_for("a").is_err());
    }

    #[test]
    fn ut_pap_628_verified_latest_rejects_inconsistent_signed_proofs() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a signed root with inconsistent latest/ordinal,
        // predecessor, tip, document, version or entry signature claims verified.
        for fault in [
            "ordinal",
            "predecessor",
            "genesis",
            "tip",
            "document",
            "version",
            "signature",
        ] {
            let (_directory, ledger, identity) = setup();
            ledger.record(&identity, "first", b"a", "t".into()).unwrap();
            ledger
                .record(&identity, "target", b"b", "t".into())
                .unwrap();
            ledger.record(&identity, "last", b"c", "t".into()).unwrap();
            let storage = ledger.segmented();
            let mut head = storage.head().unwrap().unwrap();
            let id = if fault == "genesis" {
                "first"
            } else {
                "target"
            };
            let mut record = storage.latest(&head, id).unwrap().unwrap();
            match fault {
                "tip" => head.tip = "00".repeat(32),
                "predecessor" | "genesis" => record.entry.prev_hash = "11".repeat(32),
                "document" => record.entry.document_id = "wrong".into(),
                "version" => record.document_version = 99,
                _ => record.entry.timestamp = "changed".into(),
            }
            if fault != "signature" {
                record.entry.signature =
                    hex_encode(&identity.sign(&record.entry.signing_payload()).to_bytes());
            }
            if fault != "tip" {
                let mut mapping = storage.store_record(&record).unwrap();
                let mut nodes = Nodes(&storage);
                // Ordinal mismatch changes only the latest mapping; every other
                // case publishes matching mappings so its own proof check rejects.
                if fault != "ordinal" {
                    head.root = PathIndex::new(&mut nodes)
                        .set(
                            head.root.as_deref(),
                            &mapping.path.clone(),
                            Some(mapping.clone()),
                        )
                        .unwrap();
                }
                mapping.path = document_key(id);
                head.root = PathIndex::new(&mut nodes)
                    .set(head.root.as_deref(), &mapping.path.clone(), Some(mapping))
                    .unwrap();
            }
            storage.select(&identity, head).unwrap();
            assert!(ledger.verified_latest_for(id).is_err(), "{fault}");
        }
    }

    #[test]
    fn ut_pap_628_ledger_refusal_and_interrupted_head_are_atomic() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: wrong-author, stale-version or failed selection
        // advances the chain, or an orphan is returned as the latest publication.
        let (_directory, ledger, identity) = setup();
        let first = ledger.record(&identity, "a", b"first", "t".into()).unwrap();
        let storage = ledger.segmented();
        let head_path = storage.root.join("HEAD");
        let before = fs::read(&head_path).unwrap();
        let other_directory = tempfile::tempdir().unwrap();
        let other =
            NodeIdentity::load_or_generate(&other_directory.path().join("node.key")).unwrap();
        assert!(ledger.record(&other, "a", b"bad", "t".into()).is_err());
        assert_eq!(fs::read(&head_path).unwrap(), before);
        assert!(matches!(
            ledger.record_with_peer_after_version(
                &identity,
                "a",
                b"bad",
                "t".into(),
                None,
                DocumentVersionExpectation::Unpublished
            ),
            Err(LedgerError::DocumentVersionMismatch { current: Some(0) })
        ));
        assert_eq!(fs::read(&head_path).unwrap(), before);
        fs::create_dir(head_path.with_extension("tmp")).unwrap();
        assert!(ledger
            .record(&identity, "a", b"second", "t".into())
            .is_err());
        assert_eq!(fs::read(&head_path).unwrap(), before);
        assert_eq!(ledger.latest_for("a").unwrap(), Some(first));
        fs::remove_dir(head_path.with_extension("tmp")).unwrap();
        let second = ledger
            .record(&identity, "a", b"second", "t".into())
            .unwrap();
        assert_eq!(second.index, 1);
        assert_eq!(ledger.read_all().unwrap().len(), 2);
    }
    #[test]
    fn ut_pap_628_ledger_corruption_never_falls_back_to_jsonl() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a corrupt or missing selected head/index/record is
        // treated as an empty or legacy ledger and produces a false clean version.
        let (_directory, ledger, identity) = setup();
        ledger.record(&identity, "a", b"first", "t".into()).unwrap();
        let storage = ledger.segmented();
        let head_path = storage.root.join("HEAD");
        let bytes = fs::read(&head_path).unwrap();
        let head = storage.head().unwrap().unwrap();
        fs::write(&head_path, b"broken").unwrap();
        assert!(ledger.latest_for("a").is_err());
        assert!(ledger.verified_latest_for("a").is_err());
        fs::remove_file(&head_path).unwrap();
        assert!(ledger.latest_for("a").is_err());
        assert!(ledger.verified_latest_for("a").is_err());
        let mut unsupported = head.clone();
        unsupported.schema = 2;
        storage.select(&identity, unsupported).unwrap();
        assert!(ledger.latest_for("a").is_err());
        assert!(ledger.verified_latest_for("a").is_err());
        fs::write(&head_path, &bytes).unwrap();
        let node = storage.root.join("nodes").join(head.root.as_ref().unwrap());
        let node_bytes = fs::read(&node).unwrap();
        fs::write(&node, b"broken").unwrap();
        assert!(ledger.latest_for("a").is_err());
        assert!(ledger.verified_latest_for("a").is_err());
        fs::write(&node, node_bytes).unwrap();
        let mut nodes = Nodes(&storage);
        let entry = PathIndex::new(&mut nodes)
            .get(head.root.as_deref(), &document_key("a"))
            .unwrap()
            .unwrap();
        let object = storage.root.join("objects").join(entry.sha256);
        let object_bytes = fs::read(&object).unwrap();
        fs::write(&object, b"broken").unwrap();
        assert!(ledger.latest_for("a").is_err());
        assert!(ledger.verified_latest_for("a").is_err());
        fs::remove_file(&object).unwrap();
        assert!(ledger.latest_for("a").is_err());
        assert!(ledger.verified_latest_for("a").is_err());
        fs::write(&object, object_bytes).unwrap();
        assert_eq!(
            ledger.latest_for("a").unwrap().unwrap().document_version,
            Some(0)
        );
    }
    #[test]
    fn ut_pap_628_whole_indexed_ledger_loss_never_reactivates_legacy() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: deleting the entire indexed directory reactivates
        // retained JSONL, hides the latest publication, or creates a fresh ledger.
        let (directory, ledger, identity) = setup();
        let first = ledger.record(&identity, "a", b"first", "t".into()).unwrap();
        let legacy = serde_json::to_vec(&first).unwrap();
        fs::write(&ledger.path, &legacy).unwrap();
        ledger
            .record(&identity, "a", b"second", "t".into())
            .unwrap();
        let storage = ledger.segmented();
        let selected = fs::read(storage.selection_path()).unwrap();
        fs::rename(&storage.root, directory.path().join("unavailable-index")).unwrap();
        let reopened = Ledger::new(ledger.path.clone());
        assert!(
            reopened.latest_for("a").is_err(),
            "retained legacy history must not become current"
        );
        assert!(reopened.read_all().is_err());
        assert!(reopened
            .record(&identity, "a", b"third", "t".into())
            .is_err());
        assert_eq!(fs::read(&ledger.path).unwrap(), legacy);
        assert_eq!(fs::read(storage.selection_path()).unwrap(), selected);
        assert!(!storage.root.exists());
    }
    #[test]
    fn ut_pap_628_ledger_selector_refusal_and_interrupted_selection() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a corrupt/foreign selector is ignored, recovery
        // scans retained JSONL, or ordinary reads/appends rewrite format selection.
        let (_directory, ledger, identity) = setup();
        let first = ledger.record(&identity, "a", b"first", "t".into()).unwrap();
        let second = ledger
            .record(&identity, "a", b"second", "t".into())
            .unwrap();
        let storage = ledger.segmented();
        let selected = fs::read(storage.selection_path()).unwrap();
        let head = fs::read(storage.root.join("HEAD")).unwrap();
        for fault in ["corrupt", "schema", "author", "signature"] {
            let mut wrong: Head = serde_json::from_slice(&selected).unwrap();
            match fault {
                "schema" => wrong.schema += 1,
                "author" => {
                    let foreign = tempfile::tempdir().unwrap();
                    let other =
                        NodeIdentity::load_or_generate(&foreign.path().join("node.key")).unwrap();
                    wrong.author = other.fingerprint();
                    wrong.signature = hex_encode(&other.sign(&wrong.payload().unwrap()).to_bytes());
                }
                _ => wrong.signature = "00".repeat(64),
            }
            let bytes = if fault == "corrupt" {
                b"corrupt".to_vec()
            } else {
                serde_json::to_vec(&wrong).unwrap()
            };
            fs::write(storage.selection_path(), &bytes).unwrap();
            assert!(ledger.latest_for("a").is_err(), "{fault}");
            assert!(ledger.read_all().is_err(), "{fault}");
            assert!(
                ledger.record(&identity, "a", b"third", "t".into()).is_err(),
                "{fault}"
            );
            assert_eq!(fs::read(storage.selection_path()).unwrap(), bytes);
            assert_eq!(fs::read(storage.root.join("HEAD")).unwrap(), head);
        }
        // Exact interruption boundary: complete indexed directory is durable,
        // but its independent selector was not written before process exit.
        fs::remove_file(storage.selection_path()).unwrap();
        fs::write(&ledger.path, b"retained JSONL must not be read").unwrap();
        let identity = Arc::new(identity);
        let reader = Ledger::for_identity(ledger.path.clone(), identity.clone());
        assert_eq!(reader.latest_for("a").unwrap(), Some(second.clone()));
        assert_eq!(reader.read_all().unwrap(), vec![first, second]);
        assert_eq!(fs::read(storage.root.join("HEAD")).unwrap(), head);
        let pin = fs::read(storage.selection_path()).unwrap();
        WORK.with(|work| work.set(Work::default()));
        reader.latest_for("a").unwrap();
        assert_eq!(WORK.with(|work| work.get()).writes, 0);
        reader.record(&identity, "a", b"third", "t".into()).unwrap();
        assert_eq!(fs::read(storage.selection_path()).unwrap(), pin);
        assert_eq!(
            fs::read(&ledger.path).unwrap(),
            b"retained JSONL must not be read"
        );
    }
    #[test]
    fn ut_pap_628_noncontiguous_legacy_ledger_is_refused() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a signed but noncontiguous legacy chain creates a
        // selected index whose ordinal keys cannot reconstruct the original proof.
        let (_directory, ledger, identity) = setup();
        let mut entry = LedgerEntry {
            index: 4,
            document_version: None,
            document_id: "a".into(),
            prev_hash: GENESIS_HASH.into(),
            content_hash: content_hash(b"body"),
            author: identity.fingerprint(),
            timestamp: "t".into(),
            peer: None,
            signature: String::new(),
            schema: None,
            alg: None,
            pq_author: None,
            pq_signature: None,
        };
        entry.signature = hex_encode(&identity.sign(&entry.signing_payload()).to_bytes());
        let original = serde_json::to_vec(&entry).unwrap();
        fs::write(&ledger.path, &original).unwrap();
        assert!(ledger.prepare(&identity).is_err());
        assert!(!ledger.segmented().root.exists());
        assert_eq!(fs::read(&ledger.path).unwrap(), original);
    }

    #[test]
    fn ut_pap_628_two_handles_cannot_publish_the_same_version() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: separately constructed handles both select global
        // entry 1 and report success, silently losing one accepted publication.
        let (_directory, ledger, identity) = setup();
        ledger.record(&identity, "a", b"first", "t".into()).unwrap();
        let other = Ledger::new(ledger.path.clone());
        std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                ledger.record_with_peer_after_version(
                    &identity,
                    "a",
                    b"a",
                    "t".into(),
                    None,
                    DocumentVersionExpectation::Version(0),
                )
            });
            let b = scope.spawn(|| {
                other.record_with_peer_after_version(
                    &identity,
                    "a",
                    b"b",
                    "t".into(),
                    None,
                    DocumentVersionExpectation::Version(0),
                )
            });
            let outcomes = [a.join().unwrap(), b.join().unwrap()];
            assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
            assert_eq!(
                outcomes
                    .iter()
                    .filter(|outcome| matches!(
                        outcome,
                        Err(LedgerError::DocumentVersionMismatch { current: Some(1) })
                    ))
                    .count(),
                1
            );
        });
        assert_eq!(ledger.read_all().unwrap().len(), 2);
    }

    pub(in crate::ledger) fn verify_pre_upgrade_versions_for_fallback(
        id: &NodeIdentity,
        entries: &[LedgerEntry],
        doc_id: &str,
        expected: &[(LedgerEntry, u64)],
    ) {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new(dir.path().join("ledger.jsonl.d"));
        fs::create_dir_all(storage.root.join("objects")).unwrap();
        fs::create_dir_all(storage.root.join("nodes")).unwrap();
        let mut indexed = BTreeMap::new();
        let mut versions = BTreeMap::<String, u64>::new();
        for entry in entries {
            let v = versions.entry(entry.document_id.clone()).or_default();
            let doc_version = entry.document_version.unwrap_or(*v);
            *v = doc_version + 1;
            let record = Record {
                entry: entry.clone(),
                document_version: doc_version,
                previous_index: None,
            };
            let mut mapping = storage.store_record(&record).unwrap();
            indexed.insert(mapping.path.clone(), mapping.clone());
            mapping.path = document_key(&entry.document_id);
            indexed.insert(mapping.path.clone(), mapping);
        }
        let mut nodes = Nodes(&storage);
        let root = PathIndex::new(&mut nodes)
            .build(indexed.into_values().collect())
            .unwrap();
        let head = Head {
            schema: 1,
            author: id.fingerprint(),
            count: entries.len() as u64,
            tip: entries
                .last()
                .map(LedgerEntry::entry_hash)
                .unwrap_or_else(|| GENESIS_HASH.into()),
            root,
            signature: String::new(),
        };
        storage.select(id, head).unwrap();
        let loaded = storage.head().unwrap().unwrap();
        let got: Vec<_> = storage
            .versions_for(&loaded, doc_id)
            .unwrap()
            .into_iter()
            .map(|r| (r.entry, r.document_version))
            .collect();
        assert_eq!(got, expected);
        assert_eq!(
            storage
                .version(&loaded, doc_id, expected[1].1)
                .unwrap()
                .map(|r| (r.entry, r.document_version)),
            Some(expected[1].clone())
        );
    }
}
