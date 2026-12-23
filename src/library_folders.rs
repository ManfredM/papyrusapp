//! Identity-local document-library organization (SYS-PAP-096 / DET-PAP-168).
//!
//! Folder membership deliberately lives beside the document store. Moving a
//! document therefore has no access to, and cannot rewrite, document bytes.

use crate::library_fs::{self as fs, OpenOptions};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::record_index::{prefix_end, RecordIndex};
use serde::{Deserialize, Serialize};
mod search;

pub const FILE_NAME: &str = "library-folders.json";
const SCHEMA: u32 = 1;
const MAX_NAME_BYTES: usize = 255;
/// REQ-PAP-186 / DET-PAP-168 (issue #1487): folders nest at most five levels
/// below the library root.
pub const MAX_FOLDER_DEPTH: usize = 5;

#[derive(Debug)]
pub enum FolderError {
    Io(io::Error),
    Json(serde_json::Error),
    Corrupt(String),
    InvalidName,
    NotFound,
    DuplicateName,
    Cycle,
    NotEmpty,
    NoOp,
    TooDeep,
}

impl fmt::Display for FolderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "folder storage failed: {error}"),
            Self::Json(error) => write!(f, "folder data is unreadable: {error}"),
            Self::Corrupt(message) => write!(f, "folder data is invalid: {message}"),
            Self::InvalidName => write!(f, "folder name must contain 1 to 255 UTF-8 bytes"),
            Self::NotFound => write!(f, "folder not found"),
            Self::DuplicateName => write!(f, "a folder with that name already exists here"),
            Self::Cycle => write!(f, "folder hierarchy contains a cycle"),
            Self::NotEmpty => write!(
                f,
                "folder is not empty — move its contents before deleting it"
            ),
            Self::NoOp => write!(f, "document is already in that folder"),
            Self::TooDeep => write!(
                f,
                "a folder cannot sit more than {} levels below the library",
                depth_words(MAX_FOLDER_DEPTH)
            ),
        }
    }
}

impl std::error::Error for FolderError {}

fn depth_words(depth: usize) -> String {
    match depth {
        1 => "one".into(),
        2 => "two".into(),
        3 => "three".into(),
        4 => "four".into(),
        5 => "five".into(),
        6 => "six".into(),
        other => other.to_string(),
    }
}

impl From<io::Error> for FolderError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for FolderError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct FolderIndexFile {
    schema: u32,
    folders: Vec<FolderRecord>,
    #[serde(default)]
    assignments: BTreeMap<String, String>,
}

impl Default for FolderIndexFile {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            folders: Vec::new(),
            assignments: BTreeMap::new(),
        }
    }
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): remove the page files this
/// profile's folder index no longer reaches. It needs no `FolderIndex`: the
/// record index serializes the sweep with every writer of the same file.
pub fn sweep_replaced_pages(profile_dir: &Path, limit: usize) -> io::Result<usize> {
    let path = profile_dir.join(FILE_NAME);
    if !RecordIndex::selected(&path)? {
        return Ok(0);
    }
    // Issue #1728: an older store is upgraded first, so the pages of its
    // search records are removed by this same sweep.
    FolderIndex::new(profile_dir).map_err(|error| io::Error::other(error.to_string()))?;
    RecordIndex::open(&path)?.sweep(limit)
}

pub struct FolderIndex {
    path: PathBuf,
    state: Mutex<RecordIndex>,
    // Issue #1728: folder search reads the folder records, once per selected root.
    paths: search::Paths,
}

// REQ-PAP-346 / DET-PAP-341: one atomic ordered root selects records, sibling
// names, child links and both directions of membership. No mutation clones a map.
fn encoded(value: &str) -> String {
    value
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn decoded_hex(hex_str: &str) -> Option<String> {
    if !hex_str.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex_str.len() / 2);
    let raw = hex_str.as_bytes();
    for pair in raw.as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).ok()?;
        let byte = u8::from_str_radix(s, 16).ok()?;
        bytes.push(byte);
    }
    String::from_utf8(bytes).ok()
}
fn key(kind: &str, id: &str) -> String {
    format!("{kind}/{}", encoded(id))
}
fn key_a(id: &str) -> String {
    key("a", id)
}
fn prefix(kind: &str, parent: Option<&str>) -> String {
    format!("{kind}/{}/", encoded(parent.unwrap_or_default()))
}
fn folder_entries(folder: &FolderRecord) -> Result<Vec<(String, serde_json::Value)>, FolderError> {
    Ok(vec![
        (key("f", &folder.id), serde_json::to_value(folder)?),
        (
            format!(
                "{}{}",
                prefix("n", folder.parent_id.as_deref()),
                encoded(&normalize_name(&folder.name))
            ),
            serde_json::to_value(&folder.id)?,
        ),
        (
            format!(
                "{}{}",
                prefix("c", folder.parent_id.as_deref()),
                encoded(&folder.id)
            ),
            serde_json::to_value(folder)?,
        ),
    ])
}
fn membership(document: &str, folder: &str) -> String {
    format!("{}{}", prefix("m", Some(folder)), encoded(document))
}
/// The next index bound after `key`. A zero byte sorts after the key and before
/// every longer or later key, so a one-record page can resume without rereading it.
fn after_key(key: &str) -> String {
    let mut bytes = key.as_bytes().to_vec();
    bytes.push(0);
    String::from_utf8(bytes).expect("record keys are ASCII")
}
fn rows<T: serde::de::DeserializeOwned>(
    index: &RecordIndex,
    prefix: &str,
) -> Result<Vec<T>, FolderError> {
    Ok(index
        .range(prefix, &prefix_end(prefix), usize::MAX)?
        .into_iter()
        .map(|(_, v)| v)
        .collect())
}
fn path_in(index: &RecordIndex, id: Option<&str>) -> Result<Vec<FolderRecord>, FolderError> {
    let mut path = Vec::new();
    let mut cursor = id.map(str::to_string);
    let mut seen = HashSet::new();
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            return Err(FolderError::Cycle);
        }
        let folder: FolderRecord = index.get(&key("f", &id))?.ok_or(FolderError::NotFound)?;
        cursor = folder.parent_id.clone();
        path.push(folder);
    }
    path.reverse();
    Ok(path)
}
/// The number of folder levels below `id` (0 for a folder without children).
/// Issue #1487: a moved subtree may be several levels deep.
fn subtree_height(index: &RecordIndex, id: &str) -> Result<usize, FolderError> {
    let mut height = 0;
    let mut level = vec![id.to_string()];
    let mut seen = HashSet::from([id.to_string()]);
    loop {
        let mut next = Vec::new();
        for parent in &level {
            let children: Vec<FolderRecord> = rows(index, &prefix("c", Some(parent)))?;
            for child in children {
                if !seen.insert(child.id.clone()) {
                    return Err(FolderError::Cycle);
                }
                next.push(child.id);
            }
        }
        if next.is_empty() {
            return Ok(height);
        }
        height += 1;
        level = next;
    }
}
fn unique(
    index: &RecordIndex,
    parent: Option<&str>,
    name: &str,
    except: Option<&str>,
) -> Result<(), FolderError> {
    let id: Option<String> = index.get(&format!(
        "{}{}",
        prefix("n", parent),
        encoded(&normalize_name(name))
    ))?;
    if id.as_deref().is_some_and(|id| Some(id) != except) {
        Err(FolderError::DuplicateName)
    } else {
        Ok(())
    }
}
impl FolderIndex {
    pub fn new(profile_dir: &Path) -> Result<Self, FolderError> {
        fs::create_dir_all(profile_dir)?;
        let path = profile_dir.join(FILE_NAME);
        let selected = RecordIndex::selected(&path)?;
        let mut state = match fs::read(&path) {
            Ok(bytes) if selected || RecordIndex::is_format(&bytes) => RecordIndex::open(&path)?,
            Ok(bytes) => {
                let legacy: FolderIndexFile = serde_json::from_slice(&bytes)?;
                validate(&legacy)?;
                let mut records = BTreeMap::new();
                for folder in &legacy.folders {
                    records.extend(folder_entries(folder)?);
                }
                for (doc, folder) in legacy.assignments {
                    records.insert(key("a", &doc), serde_json::to_value(&folder)?);
                    records.insert(membership(&doc, &folder), serde_json::to_value(&doc)?);
                }
                let memory_only = fs::ensure_write(&path).is_err();
                if !memory_only {
                    let backup = path.with_extension("legacy.json");
                    match fs::read(&backup) {
                        Ok(old) if old == bytes => (),
                        Ok(_) => {
                            return Err(FolderError::Corrupt(
                                "legacy conversion backup differs".into(),
                            ))
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            write_atomic_owner_only(&backup, &bytes)?
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                let mut index = RecordIndex::empty(&path);
                index.replace_all(records, memory_only)?;
                index
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && !selected => RecordIndex::empty(&path),
            Err(e) => return Err(e.into()),
        };
        search::ensure(&mut state, &path)?;
        Ok(Self {
            path,
            state: Mutex::new(state),
            paths: Mutex::new(None),
        })
    }
    pub fn schema(&self) -> u32 {
        SCHEMA
    }
    pub fn folders(&self) -> Result<Vec<FolderRecord>, FolderError> {
        rows(&self.lock(), "f/")
    }
    pub fn search_paths(&self, text: &str) -> Result<Vec<String>, FolderError> {
        search::find(&self.lock(), &self.paths, text)
    }
    pub fn folder_for(&self, document: &str) -> Result<Option<String>, FolderError> {
        Ok(self.lock().get(&key("a", document))?)
    }
    /// Every document's folder in one index walk. One lookup per document
    /// rereads the index from its root, which stalls a large library.
    pub fn folders_for<'a>(
        &self,
        documents: impl IntoIterator<Item = &'a str>,
    ) -> Result<HashMap<String, Option<String>>, FolderError> {
        let ids: Vec<&str> = documents.into_iter().collect();
        let found: BTreeMap<String, String> =
            self.lock().get_many(ids.iter().copied().map(key_a))?;
        Ok(ids
            .into_iter()
            .map(|id| (id.to_string(), found.get(&key_a(id)).cloned()))
            .collect())
    }
    /// Issue #1434: the documents assigned directly to one folder, from its
    /// membership rows, in index order.
    pub fn documents_in(&self, folder: &str) -> Result<Vec<String>, FolderError> {
        rows(&self.lock(), &prefix("m", Some(folder)))
    }
    pub fn folder(&self, id: &str) -> Result<Option<FolderRecord>, FolderError> {
        Ok(self.lock().get(&key("f", id))?)
    }
    pub fn children(&self, parent: Option<&str>) -> Result<Vec<FolderRecord>, FolderError> {
        let mut children: Vec<FolderRecord> = rows(&self.lock(), &prefix("c", parent))?;
        children.sort_by(|a, b| {
            normalize_name(&a.name)
                .cmp(&normalize_name(&b.name))
                .then(a.id.cmp(&b.id))
        });
        Ok(children)
    }
    pub fn has_children(&self, parent: &str) -> Result<bool, FolderError> {
        let p = prefix("c", Some(parent));
        Ok(self.lock().count(&p, &prefix_end(&p))? > 0)
    }
    pub fn ancestors_including(&self, id: Option<&str>) -> Result<Vec<FolderRecord>, FolderError> {
        path_in(&self.lock(), id)
    }
    pub fn destination_tree(&self) -> Result<Vec<FolderRecord>, FolderError> {
        fn add(
            index: &FolderIndex,
            parent: Option<&str>,
            out: &mut Vec<FolderRecord>,
        ) -> Result<(), FolderError> {
            for child in index.children(parent)? {
                let id = child.id.clone();
                out.push(child);
                add(index, Some(&id), out)?;
            }
            Ok(())
        }
        let mut result = Vec::new();
        add(self, None, &mut result)?;
        Ok(result)
    }
    /// REQ-PAP-392 (issue #1488): the child of `parent` whose name equals
    /// `name` as sibling names are compared, so a moved folder merges into it.
    pub fn child_named(
        &self,
        parent: Option<&str>,
        name: &str,
    ) -> Result<Option<FolderRecord>, FolderError> {
        let index = self.lock();
        let id: Option<String> = index.get(&format!(
            "{}{}",
            prefix("n", parent),
            encoded(&normalize_name(name))
        ))?;
        match id {
            Some(id) => Ok(index.get(&key("f", &id))?),
            None => Ok(None),
        }
    }
    /// REQ-PAP-392: how many levels below the library `id` sits (0 for the root).
    pub fn depth(&self, id: Option<&str>) -> Result<usize, FolderError> {
        Ok(path_in(&self.lock(), id)?.len())
    }
    /// REQ-PAP-392: how many folder levels lie below `id`.
    pub fn height(&self, id: &str) -> Result<usize, FolderError> {
        subtree_height(&self.lock(), id)
    }
    pub fn create(&self, parent: Option<&str>, name: &str) -> Result<FolderRecord, FolderError> {
        self.create_with_id(&mint_id(), parent, name)
    }
    /// REQ-PAP-356 / DET-PAP-349 (issue #2425): create a folder with a
    /// pre-minted stable ID so interrupted creation journals replay cleanly.
    pub fn create_with_id(
        &self,
        id: &str,
        parent: Option<&str>,
        name: &str,
    ) -> Result<FolderRecord, FolderError> {
        if !valid_id(id) {
            return Err(FolderError::Corrupt(format!("invalid folder id '{id}'")));
        }
        let name = validate_name(name)?;
        let mut index = self.lock();
        if let Some(existing) = index.get::<FolderRecord>(&key("f", id))? {
            if existing.parent_id.as_deref() == parent && existing.name == name {
                return Ok(existing);
            }
            return Err(FolderError::Corrupt(format!(
                "folder id '{id}' already exists"
            )));
        }
        if path_in(&index, parent)?.len() + 1 > MAX_FOLDER_DEPTH {
            return Err(FolderError::TooDeep);
        }
        unique(&index, parent, &name, None)?;
        let folder = FolderRecord {
            id: id.to_string(),
            parent_id: parent.map(str::to_string),
            name,
        };
        let records = folder_entries(&folder)?;
        index.edit(records.into_iter().map(|(k, v)| (k, Some(v))))?;
        Ok(folder)
    }
    pub fn rename(&self, id: &str, name: &str) -> Result<FolderRecord, FolderError> {
        let name = validate_name(name)?;
        let mut index = self.lock();
        let old: FolderRecord = index.get(&key("f", id))?.ok_or(FolderError::NotFound)?;
        unique(&index, old.parent_id.as_deref(), &name, Some(id))?;
        if old.name == name {
            return Err(FolderError::NoOp);
        }
        let folder = FolderRecord {
            name,
            ..old.clone()
        };
        Self::replace_folder(&mut index, &old, &folder)?;
        Ok(folder)
    }
    /// Name and parent change together. A refusal writes nothing. A repeated
    /// request whose name and parent are already in place returns that folder.
    pub fn patch(
        &self,
        id: &str,
        name: Option<&str>,
        parent: Option<Option<&str>>,
    ) -> Result<FolderRecord, FolderError> {
        let mut index = self.lock();
        let old: FolderRecord = index.get(&key("f", id))?.ok_or(FolderError::NotFound)?;
        let new_name = match name {
            Some(name) => validate_name(name)?,
            None => old.name.clone(),
        };
        let new_parent = match parent {
            Some(parent) => parent.map(str::to_string),
            None => old.parent_id.clone(),
        };
        let name_changed = new_name != old.name;
        let parent_changed = new_parent.as_deref() != old.parent_id.as_deref();
        if !name_changed && !parent_changed {
            return if name.is_some() && parent.is_some() {
                Ok(old)
            } else {
                Err(FolderError::NoOp)
            };
        }
        unique(&index, new_parent.as_deref(), &new_name, Some(id))?;
        if parent_changed {
            let path = path_in(&index, new_parent.as_deref())?;
            if path.iter().any(|folder| folder.id == id) {
                return Err(FolderError::Cycle);
            }
            if path.len() + 1 + subtree_height(&index, id)? > MAX_FOLDER_DEPTH {
                return Err(FolderError::TooDeep);
            }
        }
        let folder = FolderRecord {
            name: new_name,
            parent_id: new_parent,
            id: old.id.clone(),
        };
        Self::replace_folder(&mut index, &old, &folder)?;
        Ok(folder)
    }
    pub fn reparent(&self, id: &str, parent: Option<&str>) -> Result<FolderRecord, FolderError> {
        let mut index = self.lock();
        let old: FolderRecord = index.get(&key("f", id))?.ok_or(FolderError::NotFound)?;
        let path = path_in(&index, parent)?;
        if path.iter().any(|f| f.id == id) {
            return Err(FolderError::Cycle);
        }
        if old.parent_id.as_deref() == parent {
            return Err(FolderError::NoOp);
        }
        unique(&index, parent, &old.name, Some(id))?;
        // REQ-PAP-186 (issue #1487): the whole moved subtree must fit within
        // the maximum depth, so its real height counts.
        if path.len() + 1 + subtree_height(&index, id)? > MAX_FOLDER_DEPTH {
            return Err(FolderError::TooDeep);
        }
        let folder = FolderRecord {
            parent_id: parent.map(str::to_string),
            ..old.clone()
        };
        Self::replace_folder(&mut index, &old, &folder)?;
        Ok(folder)
    }
    fn replace_folder(
        index: &mut RecordIndex,
        old: &FolderRecord,
        new: &FolderRecord,
    ) -> Result<(), FolderError> {
        let mut changes: Vec<_> = folder_entries(old)?
            .into_iter()
            .map(|(k, _)| (k, None))
            .collect();
        changes.extend(folder_entries(new)?.into_iter().map(|(k, v)| (k, Some(v))));
        index.edit(changes)?;
        Ok(())
    }
    pub fn assign(&self, document: &str, folder: Option<&str>) -> Result<(), FolderError> {
        if document.trim().is_empty() {
            return Err(FolderError::Corrupt("empty document id".into()));
        }
        let (change_key, change_lock) =
            crate::search::changes::lock_for(self.path.parent().expect("profile"), document)?;
        let _guard = change_lock
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let mut index = self.lock();
        if let Some(id) = folder {
            if index.get::<FolderRecord>(&key("f", id))?.is_none() {
                return Err(FolderError::NotFound);
            }
        }
        let current: Option<String> = index.get(&key("a", document))?;
        if current.as_deref() == folder {
            return Err(FolderError::NoOp);
        }
        let mut edits = vec![(
            key("a", document),
            folder.map(serde_json::to_value).transpose()?,
        )];
        if let Some(old) = current {
            edits.push((membership(document, &old), None));
        }
        if let Some(new) = folder {
            edits.push((
                membership(document, new),
                Some(serde_json::to_value(document)?),
            ));
        }
        crate::search::changes::record(&change_key, false)?;
        index.edit(edits)?;
        Ok(())
    }
    pub fn remove_empty(
        &self,
        id: &str,
        mut is_live: impl FnMut(&str) -> Result<bool, FolderError>,
    ) -> Result<(), FolderError> {
        let mut index = self.lock();
        let folder: FolderRecord = index.get(&key("f", id))?.ok_or(FolderError::NotFound)?;
        let p = prefix("c", Some(id));
        if index.count(&p, &prefix_end(&p))? > 0 {
            return Err(FolderError::NotEmpty);
        }
        let start = prefix("m", Some(id));
        let end = prefix_end(&start);
        let mut lower = start;
        let mut edits: Vec<_> = folder_entries(&folder)?
            .into_iter()
            .map(|(k, _)| (k, None))
            .collect();
        // One membership at a time. A live document refuses before the rest of
        // the folder is read; only an entirely absent folder removes every record.
        loop {
            let page = index.range::<String>(&lower, &end, 1)?;
            let Some((member_key, document)) = page.into_iter().next() else {
                break;
            };
            if is_live(&document)? {
                return Err(FolderError::NotEmpty);
            }
            edits.push((key("a", &document), None));
            edits.push((membership(&document, id), None));
            lower = after_key(&member_key);
        }
        index.edit(edits)?;
        Ok(())
    }
    pub fn remove_document(&self, document: &str) -> Result<(), FolderError> {
        let mut index = self.lock();
        let folder: Option<String> = index.get(&key("a", document))?;
        if let Some(folder) = folder {
            index.edit([
                (key("a", document), None),
                (membership(document, &folder), None),
            ])?;
        }
        Ok(())
    }
    pub fn export_snapshot(
        &self,
    ) -> Result<(Vec<FolderRecord>, BTreeMap<String, String>), FolderError> {
        let index = self.lock();
        let folders: Vec<FolderRecord> = rows(&index, "f/")?;
        let assign_rows: Vec<(String, String)> =
            index.range("a/", &prefix_end("a/"), usize::MAX)?;
        let mut assignments = BTreeMap::new();
        for (raw_key, folder_id) in assign_rows {
            if let Some(doc_id) = raw_key.strip_prefix("a/").and_then(decoded_hex) {
                assignments.insert(doc_id, folder_id);
            }
        }
        Ok((folders, assignments))
    }
    pub fn apply_synced(
        &self,
        folders: &[FolderRecord],
        assignments: &BTreeMap<String, String>,
    ) -> Result<(), FolderError> {
        let valid_ids: HashSet<&str> = folders.iter().map(|f| f.id.as_str()).collect();
        let filtered_assignments: BTreeMap<String, String> = assignments
            .iter()
            .filter(|(_, fid)| valid_ids.contains(fid.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let file = FolderIndexFile {
            schema: SCHEMA,
            folders: folders.to_vec(),
            assignments: filtered_assignments.clone(),
        };
        validate(&file)?;
        let mut records = BTreeMap::new();
        for folder in folders {
            records.extend(folder_entries(folder)?);
        }
        for (doc, folder) in filtered_assignments {
            records.insert(key("a", &doc), serde_json::to_value(&folder)?);
            records.insert(membership(&doc, &folder), serde_json::to_value(&doc)?);
        }
        let mut index = self.lock();
        let memory_only = fs::ensure_write(&self.path).is_err();
        index.replace_all(records, memory_only)?;
        search::ensure(&mut index, &self.path)?;
        *self.paths.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, RecordIndex> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn validate_name(name: &str) -> Result<String, FolderError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_BYTES {
        return Err(FolderError::InvalidName);
    }
    Ok(trimmed.to_string())
}

fn normalize_name(name: &str) -> String {
    name.trim().to_lowercase()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub(crate) fn mint_id() -> String {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("OS random number generator unavailable");
    let mut value = String::with_capacity(36);
    value.push_str("fld-");
    for byte in bytes {
        use std::fmt::Write as _;
        write!(&mut value, "{byte:02x}").expect("write to string");
    }
    value
}

fn validate(state: &FolderIndexFile) -> Result<(), FolderError> {
    if state.schema != SCHEMA {
        return Err(FolderError::Corrupt(format!(
            "unsupported schema {}",
            state.schema
        )));
    }
    let mut ids = HashSet::new();
    for folder in &state.folders {
        if !valid_id(&folder.id) || !ids.insert(folder.id.as_str()) {
            return Err(FolderError::Corrupt(format!(
                "invalid or duplicate folder id '{}'",
                folder.id
            )));
        }
        validate_name(&folder.name)?;
    }
    let by_id = state
        .folders
        .iter()
        .map(|folder| (folder.id.as_str(), folder))
        .collect::<HashMap<_, _>>();
    let mut siblings = HashSet::new();
    for folder in &state.folders {
        if folder
            .parent_id
            .as_deref()
            .is_some_and(|parent| !by_id.contains_key(parent))
        {
            return Err(FolderError::Corrupt(format!(
                "missing parent for '{}'",
                folder.id
            )));
        }
        let sibling_key = (folder.parent_id.as_deref(), normalize_name(&folder.name));
        if !siblings.insert(sibling_key) {
            return Err(FolderError::DuplicateName);
        }
        let mut seen = HashSet::new();
        let mut cursor = Some(folder.id.as_str());
        while let Some(id) = cursor {
            if !seen.insert(id) {
                return Err(FolderError::Cycle);
            }
            cursor = by_id
                .get(id)
                .and_then(|current| current.parent_id.as_deref());
        }
    }
    if let Some((document, folder)) = state.assignments.iter().find(|(document, folder)| {
        document.trim().is_empty() || !by_id.contains_key(folder.as_str())
    }) {
        return Err(FolderError::Corrupt(format!(
            "invalid assignment '{document}' → '{folder}'"
        )));
    }
    Ok(())
}

fn write_atomic_owner_only(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    #[cfg(windows)]
    crate::private_fs::owner_only_file(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod proportional_tests {
    use super::*;
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: one placement rewrites unrelated assignments, deletion
    // probes unrelated documents, or a requested corrupt page returns root.
    #[test]
    fn ut_pap_628_folder_work_tracks_membership_changes() {
        for count in [100, 10_000] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(FILE_NAME);
            let assignments: BTreeMap<_, _> = (0..count)
                .map(|n| (format!("doc-{n:05}"), "first".to_string()))
                .collect();
            let legacy = FolderIndexFile {
                schema: 1,
                folders: vec![
                    FolderRecord {
                        id: "first".into(),
                        parent_id: None,
                        name: "First".into(),
                    },
                    FolderRecord {
                        id: "second".into(),
                        parent_id: None,
                        name: "Second".into(),
                    },
                ],
                assignments,
            };
            std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
            let folders = FolderIndex::new(root.path()).unwrap();
            crate::record_index::take_work();
            folders.assign("doc-00000", Some("second")).unwrap();
            assert_eq!(
                folders.folder_for("doc-00000").unwrap().as_deref(),
                Some("second")
            );
            assert_eq!(
                folders
                    .folder_for(&format!("doc-{:05}", count - 1))
                    .unwrap()
                    .as_deref(),
                Some("first")
            );
            let work = crate::record_index::take_work();
            assert!(
                work.0 < 100 && work.1 < 30 && work.2 < 150_000,
                "{count} records: {work:?}"
            );
            let ids = (0..count)
                .map(|n| format!("doc-{n:05}"))
                .collect::<Vec<_>>();
            crate::record_index::take_work();
            let placed = folders.folders_for(ids.iter().map(String::as_str)).unwrap();
            let once = crate::record_index::take_work().0;
            assert_eq!(placed.len(), ids.len());
            assert!(placed
                .values()
                .any(|folder| folder.as_deref() == Some("first")));
            if count == 100 {
                crate::record_index::take_work();
                for id in &ids {
                    folders.folder_for(id).unwrap();
                }
                let repeated = crate::record_index::take_work().0;
                assert!(
                    once.saturating_mul(8) < repeated,
                    "one pass read {once} pages, per document read {repeated}"
                );
            } else {
                assert!(once < 800, "{count} records still read {once} index pages");
            }
            // CONFORMANCE: REQ-PAP-309 / UT-PAP-628
            // COUNTEREXAMPLE: opening the phone library looks up every document's
            // folder separately and rereads the index from its root each time.
            let mut checked = Vec::new();
            assert!(matches!(
                folders.remove_empty("second", |id| {
                    checked.push(id.to_string());
                    Ok(true)
                }),
                Err(FolderError::NotEmpty)
            ));
            assert_eq!(checked, vec!["doc-00000"]);
            // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
            // COUNTEREXAMPLE: refusing to delete a folder reads every membership
            // before noticing that one document is still there.
            crate::record_index::take_work();
            let mut seen = 0;
            assert!(matches!(
                folders.remove_empty("first", |_| {
                    seen += 1;
                    Ok(true)
                }),
                Err(FolderError::NotEmpty)
            ));
            assert_eq!(seen, 1, "{count} memberships");
            let refusal = crate::record_index::take_work();
            assert_eq!(refusal.1, 0, "{count} memberships: refusal must not write");
            assert!(
                refusal.0 < 40,
                "{count} memberships read {} index nodes",
                refusal.0
            );
            folders.remove_document("doc-00000").unwrap();
            folders
                .remove_empty("second", |_| {
                    panic!("empty folder must not inspect any document")
                })
                .unwrap();
            let head: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            std::fs::write(
                path.with_extension("records")
                    .join(head["root"]["digest"].as_str().unwrap()),
                b"bad page",
            )
            .unwrap();
            assert!(folders.folder_for("doc-00001").is_err());
            assert!(folders.children(None).is_err());
            assert!(FolderIndex::new(root.path()).is_err());
        }
    }

    #[test]
    fn ut_pap_918_folder_create_full_flushes_stay_constant() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-918
        // COUNTEREXAMPLE: a folder create in a large library needs hundreds of
        // full device flushes because each changed page is flushed on its own.
        let root = tempfile::tempdir().unwrap();
        let folders = FolderIndex::new(root.path()).unwrap();
        crate::record_index::take_full_flushes();
        crate::record_index::take_work();
        let first = folders.create(None, "Facharzttraining").unwrap();
        let small = crate::record_index::take_full_flushes();
        let mut created = vec![first.clone()];
        let mut parent = first.clone();
        for n in 0..60 {
            let region = folders
                .create(None, &format!("Arbeitstechniken {n}"))
                .unwrap();
            created.push(folders.create(Some(&region.id), "Grundlagen").unwrap());
            created.push(region.clone());
            parent = region;
        }
        crate::record_index::take_full_flushes();
        crate::record_index::take_work();
        let deep = folders
            .create(Some(&parent.id), "Rapid Sequence Induction")
            .unwrap();
        created.push(deep);
        let large = crate::record_index::take_full_flushes();
        let written = crate::record_index::take_work().1;
        assert!(
            written >= 2,
            "a create writes pages and the head: {written}"
        );
        assert_eq!(
            (small, large),
            (2, 2),
            "full flushes per create: the head file and its directory"
        );
        let reopened = FolderIndex::new(root.path()).unwrap();
        for folder in &created {
            assert_eq!(reopened.folder(&folder.id).unwrap().as_ref(), Some(folder));
        }
        assert!(!reopened.search_paths("rapid sequence").unwrap().is_empty());
    }

    #[test]
    fn ut_pap_628_missing_membership_does_not_hide_a_later_live_document() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a missing membership lets the folder delete while a
        // later live document remains, or the check keeps reading after that document.
        let root = tempfile::tempdir().unwrap();
        let folders = FolderIndex::new(root.path()).unwrap();
        let shelf = folders.create(None, "Shelf").unwrap();
        for id in ["a", "b", "c"] {
            folders.assign(id, Some(&shelf.id)).unwrap();
        }
        let mut seen = Vec::new();
        assert!(matches!(
            folders.remove_empty(&shelf.id, |id| {
                seen.push(id.to_string());
                Ok(id == "b")
            }),
            Err(FolderError::NotEmpty)
        ));
        assert_eq!(seen, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(
            folders.folder_for("c").unwrap().as_deref(),
            Some(shelf.id.as_str())
        );
    }
}
