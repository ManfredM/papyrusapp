//! REQ-PAP-346 / DET-PAP-341: bounded immutable ordered metadata pages.
//! Authoritative callers use library_fs; derived callers live at excluded paths.
use crate::library_fs as fs;
use crate::protected_library::path_index::bytes_digest;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

const PAGE: usize = 32;
const FORMAT: &str = "papyrus-record-index-v1";
const MAX_DEPTH: usize = 64;
fn invalid(message: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}
fn key_ok(key: &str) -> bool {
    !key.is_empty() && key.len() <= 1024 && key.bytes().all(|b| (32..127).contains(&b))
}
fn digest_ok(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Child {
    min: String,
    max: String,
    count: u64,
    digest: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "items",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Node {
    Leaf(Vec<(String, Value)>),
    Branch(Vec<Child>),
}
impl Node {
    fn len(&self) -> usize {
        match self {
            Self::Leaf(v) => v.len(),
            Self::Branch(v) => v.len(),
        }
    }
    fn summary(&self, digest: String) -> io::Result<Child> {
        if self.len() == 0 || self.len() > PAGE {
            return Err(invalid("invalid record page size"));
        }
        let (keys, count): (Vec<_>, u64) = match self {
            Self::Leaf(v) => (v.iter().map(|(k, _)| k.as_str()).collect(), v.len() as u64),
            Self::Branch(v) => {
                if v.iter().any(|c| {
                    c.count == 0 || !digest_ok(&c.digest) || !key_ok(&c.min) || c.min > c.max
                }) || v.windows(2).any(|p| p[0].max >= p[1].min)
                {
                    return Err(invalid("invalid record child"));
                }
                (
                    v.iter().map(|c| c.max.as_str()).collect(),
                    v.iter()
                        .try_fold(0u64, |n, c| n.checked_add(c.count))
                        .ok_or_else(|| invalid("record count overflow"))?,
                )
            }
        };
        if keys.iter().any(|k| !key_ok(k)) || keys.windows(2).any(|p| p[0] >= p[1]) {
            return Err(invalid("record keys are invalid or unordered"));
        }
        let min = match self {
            Self::Leaf(v) => v[0].0.clone(),
            Self::Branch(v) => v[0].min.clone(),
        };
        Ok(Child {
            min,
            max: keys.last().unwrap().to_string(),
            count,
            digest,
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    format: String,
    root: Option<Child>,
}

trait Nodes {
    fn load(&self, digest: &str) -> io::Result<Vec<u8>>;
    fn save(&mut self, digest: &str, bytes: Vec<u8>) -> io::Result<()>;
}
struct Tree<'a, S: Nodes>(&'a mut S);
impl<S: Nodes> Tree<'_, S> {
    fn read(&self, child: &Child, depth: usize) -> io::Result<Node> {
        if depth > MAX_DEPTH || !digest_ok(&child.digest) {
            return Err(invalid("invalid record tree depth/address"));
        }
        let bytes = self.0.load(&child.digest)?;
        if bytes.len() > 4 * 1024 * 1024 || bytes_digest(&bytes) != child.digest {
            return Err(invalid("record page digest/size mismatch"));
        }
        let node: Node = serde_json::from_slice(&bytes).map_err(invalid)?;
        if node.summary(child.digest.clone())? != *child {
            return Err(invalid("record child summary mismatch"));
        }
        Ok(node)
    }
    fn save(&mut self, node: Node) -> io::Result<Child> {
        let bytes = serde_json::to_vec(&node).map_err(invalid)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(invalid("record page exceeds byte bound"));
        }
        let digest = bytes_digest(&bytes);
        let child = node.summary(digest.clone())?;
        self.0.save(&digest, bytes)?;
        Ok(child)
    }
    fn get(&self, root: Option<&Child>, key: &str, depth: usize) -> io::Result<Option<Value>> {
        let Some(root) = root else {
            return Ok(None);
        };
        if key > root.max.as_str() {
            return Ok(None);
        }
        match self.read(root, depth)? {
            Node::Leaf(v) => Ok(v
                .binary_search_by(|(k, _)| k.as_str().cmp(key))
                .ok()
                .map(|i| v[i].1.clone())),
            Node::Branch(v) => self.get(
                v.get(v.partition_point(|c| c.max.as_str() < key)),
                key,
                depth + 1,
            ),
        }
    }
    fn get_many(
        &self,
        root: Option<&Child>,
        keys: &[String],
        out: &mut BTreeMap<String, Value>,
        depth: usize,
    ) -> io::Result<()> {
        let Some(root) = root else {
            return Ok(());
        };
        let start = keys.partition_point(|key| key < &root.min);
        let end = keys.partition_point(|key| key <= &root.max);
        let keys = &keys[start..end];
        if keys.is_empty() {
            return Ok(());
        }
        match self.read(root, depth)? {
            Node::Leaf(values) => {
                for key in keys {
                    if let Ok(i) = values.binary_search_by(|(k, _)| k.cmp(key)) {
                        out.insert(key.clone(), values[i].1.clone());
                    }
                }
            }
            Node::Branch(children) => {
                for child in children {
                    self.get_many(Some(&child), keys, out, depth + 1)?;
                }
            }
        }
        Ok(())
    }
    fn pack(&mut self, node: Node) -> io::Result<Vec<Child>> {
        if node.len() == 0 {
            return Ok(vec![]);
        }
        if node.len() <= PAGE {
            return self.save(node).map(|c| vec![c]);
        }
        match node {
            Node::Leaf(mut v) => {
                let right = v.split_off(v.len() / 2);
                Ok(vec![
                    self.save(Node::Leaf(v))?,
                    self.save(Node::Leaf(right))?,
                ])
            }
            Node::Branch(mut v) => {
                let right = v.split_off(v.len() / 2);
                Ok(vec![
                    self.save(Node::Branch(v))?,
                    self.save(Node::Branch(right))?,
                ])
            }
        }
    }
    fn edit(
        &mut self,
        root: Option<&Child>,
        key: &str,
        value: Option<&Value>,
        depth: usize,
    ) -> io::Result<Vec<Child>> {
        let Some(root) = root else {
            return match value {
                Some(v) => self.pack(Node::Leaf(vec![(key.into(), v.clone())])),
                None => Ok(vec![]),
            };
        };
        match self.read(root, depth)? {
            Node::Leaf(mut v) => {
                match (v.binary_search_by(|(k, _)| k.as_str().cmp(key)), value) {
                    (Ok(i), Some(value)) if v[i].1 == *value => return Ok(vec![root.clone()]),
                    (Ok(i), Some(value)) => v[i].1 = value.clone(),
                    (Ok(i), None) => {
                        v.remove(i);
                    }
                    (Err(i), Some(value)) => v.insert(i, (key.into(), value.clone())),
                    (Err(_), None) => return Ok(vec![root.clone()]),
                }
                self.pack(Node::Leaf(v))
            }
            Node::Branch(mut v) => {
                let i = v.partition_point(|c| c.max.as_str() < key).min(v.len() - 1);
                let changed = self.edit(Some(&v[i]), key, value, depth + 1)?;
                if changed.as_slice() == [v[i].clone()] {
                    return Ok(vec![root.clone()]);
                }
                v.splice(i..=i, changed);
                // Merge adjacent underfilled peers without visiting other pages.
                if v.len() > 1 {
                    let i = i.min(v.len() - 1).saturating_sub(1);
                    let left = self.read(&v[i], depth + 1)?;
                    let right = self.read(&v[i + 1], depth + 1)?;
                    if left.len() + right.len() <= PAGE {
                        let merged = match (left, right) {
                            (Node::Leaf(mut a), Node::Leaf(b)) => {
                                a.extend(b);
                                Some(Node::Leaf(a))
                            }
                            (Node::Branch(mut a), Node::Branch(b)) => {
                                a.extend(b);
                                Some(Node::Branch(a))
                            }
                            _ => None,
                        };
                        if let Some(node) = merged {
                            let child = self.save(node)?;
                            v.splice(i..=i + 1, [child]);
                        }
                    }
                }
                // Unary paths carry no information and need no persisted page.
                if v.len() == 1 {
                    return Ok(v);
                }
                self.pack(Node::Branch(v))
            }
        }
    }
    fn rank(&self, root: Option<&Child>, key: &str, depth: usize) -> io::Result<u64> {
        let Some(root) = root else {
            return Ok(0);
        };
        if root.max.as_str() < key {
            return Ok(root.count);
        }
        match self.read(root, depth)? {
            Node::Leaf(v) => Ok(v.partition_point(|(k, _)| k.as_str() < key) as u64),
            Node::Branch(v) => {
                let i = v.partition_point(|c| c.max.as_str() < key);
                Ok(v[..i].iter().map(|c| c.count).sum::<u64>()
                    + self.rank(v.get(i), key, depth + 1)?)
            }
        }
    }
    fn range(
        &self,
        root: Option<&Child>,
        lower: &str,
        upper: &str,
        limit: usize,
        result: &mut Vec<(String, Value)>,
        depth: usize,
    ) -> io::Result<()> {
        let Some(root) = root else {
            return Ok(());
        };
        if result.len() >= limit || root.max.as_str() < lower {
            return Ok(());
        }
        match self.read(root, depth)? {
            Node::Leaf(v) => result.extend(
                v.into_iter()
                    .filter(|(k, _)| k.as_str() >= lower && k.as_str() < upper)
                    .take(limit - result.len()),
            ),
            Node::Branch(v) => {
                for child in v.iter().skip_while(|c| c.max.as_str() < lower) {
                    self.range(Some(child), lower, upper, limit, result, depth + 1)?;
                    if child.max.as_str() >= upper || result.len() >= limit {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
    fn build(&mut self, records: BTreeMap<String, Value>) -> io::Result<Option<Child>> {
        let records: Vec<_> = records.into_iter().collect();
        let mut level = Vec::new();
        for page in records.chunks(PAGE) {
            level.push(self.save(Node::Leaf(page.to_vec()))?);
        }
        while level.len() > 1 {
            let mut next = Vec::new();
            for page in level.chunks(PAGE) {
                next.push(self.save(Node::Branch(page.to_vec()))?);
            }
            level = next;
        }
        Ok(level.pop())
    }
}

#[derive(Default)]
struct Staged {
    directory: PathBuf,
    nodes: BTreeMap<String, Vec<u8>>,
    memory: Option<std::sync::Arc<BTreeMap<String, Vec<u8>>>>,
}
impl Nodes for Staged {
    fn load(&self, digest: &str) -> io::Result<Vec<u8>> {
        #[cfg(test)]
        WORK.with(|w| w.borrow_mut().0 += 1);
        match self
            .nodes
            .get(digest)
            .or_else(|| self.memory.as_ref().and_then(|m| m.get(digest)))
        {
            Some(bytes) => Ok(bytes.clone()),
            None => fs::read(self.directory.join(digest)),
        }
    }
    fn save(&mut self, digest: &str, bytes: Vec<u8>) -> io::Result<()> {
        self.nodes.insert(digest.into(), bytes);
        Ok(())
    }
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): one lock per head file for the
/// whole process. Several `RecordIndex` instances may share a file; an edit
/// and a sweep hold this from reading the selected root to selecting the new
/// one, so neither loses an edit nor removes a page about to be selected.
fn writer_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(path.into())
        .or_default()
        .clone()
}

pub(crate) struct RecordIndex {
    path: PathBuf,
    head: Head,
    memory: Option<std::sync::Arc<BTreeMap<String, Vec<u8>>>>,
}
impl RecordIndex {
    pub fn empty(path: &Path) -> Self {
        Self {
            path: path.into(),
            head: Head {
                format: FORMAT.into(),
                root: None,
            },
            memory: None,
        }
    }
    pub fn is_format(bytes: &[u8]) -> bool {
        serde_json::from_slice::<Head>(bytes).is_ok_and(|h| h.format == FORMAT)
    }
    pub fn selected(path: &Path) -> io::Result<bool> {
        match fs::read(path.with_extension("selected")) {
            Ok(bytes) if bytes == FORMAT.as_bytes() => Ok(true),
            Ok(_) => Err(invalid("invalid record format selection")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
    pub fn open(path: &Path) -> io::Result<Self> {
        let selected = Self::selected(path)?;
        let head: Head = serde_json::from_slice(&fs::read(path)?).map_err(invalid)?;
        if head.format != FORMAT {
            return Err(invalid("unsupported record format"));
        }
        let index = Self {
            path: path.into(),
            head,
            memory: None,
        };
        let mut nodes = index.nodes();
        if let Some(root) = &index.head.root {
            Tree(&mut nodes).read(root, 0)?;
        }
        if !selected && fs::ensure_write(path).is_ok() {
            atomic(&path.with_extension("selected"), FORMAT.as_bytes())?;
        }
        Ok(index)
    }
    fn nodes(&self) -> Staged {
        Staged {
            directory: self.path.with_extension("records"),
            nodes: BTreeMap::new(),
            memory: self.memory.clone(),
        }
    }
    fn current_root(&self) -> io::Result<Option<Child>> {
        if self.memory.is_some() {
            return Ok(self.head.root.clone());
        }
        match fs::read(&self.path) {
            Ok(bytes) => {
                let head: Head = serde_json::from_slice(&bytes).map_err(invalid)?;
                if head.format != FORMAT {
                    return Err(invalid("selected record format changed"));
                }
                Ok(head.root)
            }
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && self.head.root.is_none()
                    && !Self::selected(&self.path)? =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    pub fn get<T: serde::de::DeserializeOwned>(&self, key: &str) -> io::Result<Option<T>> {
        if !key_ok(key) {
            return Err(invalid("invalid record key"));
        }
        self.reading(|tree, root| tree.get(root, key, 0))?
            .map(|v| serde_json::from_value(v).map_err(invalid))
            .transpose()
    }
    /// REQ-PAP-346 / DET-PAP-341 (issue #1733): a read that began before an
    /// edit may find its pages swept. When the selected root has changed, read
    /// again from the new one; an unchanged root makes the missing page real.
    fn reading<T>(
        &self,
        read: impl Fn(&Tree<Staged>, Option<&Child>) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut root = self.current_root()?;
        loop {
            #[cfg(test)]
            if let Some(hook) = AFTER_ROOT.with(|hook| hook.borrow_mut().take()) {
                hook();
            }
            let mut nodes = self.nodes();
            match read(&Tree(&mut nodes), root.as_ref()) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let current = self.current_root()?;
                    if current == root {
                        return Err(error);
                    }
                    root = current;
                }
                result => return result,
            }
        }
    }
    pub fn get_many<T: serde::de::DeserializeOwned>(
        &self,
        keys: impl IntoIterator<Item = String>,
    ) -> io::Result<BTreeMap<String, T>> {
        let mut keys: Vec<_> = keys.into_iter().collect();
        if keys.iter().any(|key| !key_ok(key)) {
            return Err(invalid("invalid record key"));
        }
        if keys.is_empty() {
            return Ok(BTreeMap::new());
        }
        keys.sort();
        keys.dedup();
        let values = self.reading(|tree, root| {
            let mut values = BTreeMap::new();
            tree.get_many(root, &keys, &mut values, 0)?;
            Ok(values)
        })?;
        values
            .into_iter()
            .map(|(key, value)| Ok((key, serde_json::from_value(value).map_err(invalid)?)))
            .collect()
    }
    pub fn range<T: serde::de::DeserializeOwned>(
        &self,
        lower: &str,
        upper: &str,
        limit: usize,
    ) -> io::Result<Vec<(String, T)>> {
        let result = self.reading(|tree, root| {
            let mut result = Vec::new();
            tree.range(root, lower, upper, limit, &mut result, 0)?;
            Ok(result)
        })?;
        result
            .into_iter()
            .map(|(k, v)| Ok((k, serde_json::from_value(v).map_err(invalid)?)))
            .collect()
    }
    pub fn count(&self, lower: &str, upper: &str) -> io::Result<u64> {
        self.reading(|tree, root| {
            tree.rank(root, upper, 0)?
                .checked_sub(tree.rank(root, lower, 0)?)
                .ok_or_else(|| invalid("reversed record range"))
        })
    }
    pub fn replace_all(
        &mut self,
        records: BTreeMap<String, Value>,
        memory_only: bool,
    ) -> io::Result<()> {
        let mut nodes = self.nodes();
        let root = Tree(&mut nodes).build(records)?;
        if memory_only {
            self.head.root = root;
            self.memory = Some(std::sync::Arc::new(nodes.nodes));
            return Ok(());
        }
        let lock = writer_lock(&self.path);
        let _writer = lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.publish(root, nodes)
    }
    /// Issue #1728: read every record and replace them all under the writer
    /// lock, so no edit of another instance of this file falls between the
    /// read and the replacement. `change` returns false to leave the index as it is.
    pub fn rewrite(
        &mut self,
        memory_only: bool,
        change: impl FnOnce(&mut BTreeMap<String, Value>) -> io::Result<bool>,
    ) -> io::Result<()> {
        let lock = writer_lock(&self.path);
        let _writer = (!memory_only).then(|| lock.lock().unwrap_or_else(PoisonError::into_inner));
        let mut records = self
            .range::<Value>(" ", "~", usize::MAX)?
            .into_iter()
            .collect();
        if !change(&mut records)? {
            return Ok(());
        }
        let mut nodes = self.nodes();
        let root = Tree(&mut nodes).build(records)?;
        if memory_only {
            self.head.root = root;
            self.memory = Some(std::sync::Arc::new(nodes.nodes));
            return Ok(());
        }
        self.publish(root, nodes)
    }
    /// The digest of the selected root page, read from the head file.
    pub fn root_digest(&self) -> io::Result<Option<String>> {
        Ok(self.current_root()?.map(|root| root.digest))
    }
    /// REQ-PAP-346 / DET-PAP-341 (issue #1733): remove up to `limit` of the
    /// page files the selected root no longer reaches and of the temporary
    /// files of an interrupted publish, neighbours in the package index
    /// first. Nothing is removed unless the whole index reads. Returns the
    /// number of files removed; fewer than `limit` means none is left.
    pub fn sweep(&self, limit: usize) -> io::Result<usize> {
        if self.memory.is_some() || !Self::selected(&self.path)? {
            return Ok(0);
        }
        let lock = writer_lock(&self.path);
        let _writer = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut nodes = self.nodes();
        let tree = Tree(&mut nodes);
        let mut reached = BTreeSet::new();
        let mut todo: Vec<(Child, usize)> =
            self.current_root()?.into_iter().map(|c| (c, 0)).collect();
        while let Some((child, depth)) = todo.pop() {
            if let Node::Branch(children) = tree.read(&child, depth)? {
                todo.extend(children.into_iter().map(|c| (c, depth + 1)));
            }
            reached.insert(child.digest);
        }
        let directory = self.path.with_extension("records");
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        // One step of a large sweep should change few pages of the package
        // index, so take what sorts together there.
        let library = fs::library_relative(&directory)?;
        let mut replaced = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let page = name.strip_suffix(".record-tmp").unwrap_or(name);
            if digest_ok(page)
                && (page.len() != name.len() || !reached.contains(page))
                && entry.file_type()?.is_file()
            {
                let order = library
                    .as_ref()
                    .and_then(|base| crate::protected_library::index_order(&base.join(name)))
                    .unwrap_or_default();
                replaced.push((order, entry.path()));
            }
        }
        replaced.sort();
        replaced.truncate(limit);
        let replaced: Vec<PathBuf> = replaced.into_iter().map(|(_, path)| path).collect();
        fs::remove_files(&replaced)?;
        Ok(replaced.len())
    }
    pub fn edit(
        &mut self,
        records: impl IntoIterator<Item = (String, Option<Value>)>,
    ) -> io::Result<()> {
        if self.memory.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "legacy folder conversion requires write admission",
            ));
        }
        let lock = writer_lock(&self.path);
        let _writer = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut nodes = self.nodes();
        let previous = self.current_root()?;
        let mut root = previous.clone();
        for (key, value) in records {
            if !key_ok(&key) {
                return Err(invalid("invalid record key"));
            }
            let children = Tree(&mut nodes).edit(root.as_ref(), &key, value.as_ref(), 0)?;
            root = match children.len() {
                0 => None,
                1 => children.into_iter().next(),
                _ => Some(Tree(&mut nodes).save(Node::Branch(children))?),
            };
        }
        if root == previous {
            return Ok(());
        }
        self.publish(root, nodes)
    }
    fn publish(&mut self, root: Option<Child>, mut staged: Staged) -> io::Result<()> {
        fs::create_dir_all(&staged.directory)?;
        // Publish only final reachable changed pages; intermediate roots are disposable.
        let mut pages = Vec::new();
        let mut todo: Vec<_> = root.iter().map(|c| c.digest.clone()).collect();
        while let Some(digest) = todo.pop() {
            let Some(bytes) = staged.nodes.remove(&digest) else {
                continue;
            };
            if let Node::Branch(children) =
                serde_json::from_slice::<Node>(&bytes).map_err(invalid)?
            {
                todo.extend(children.into_iter().map(|c| c.digest));
            }
            let path = staged.directory.join(&digest);
            match fs::read(&path) {
                Ok(old) if old == bytes => (),
                Ok(_) => return Err(invalid("immutable record page changed")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => pages.push((path, bytes)),
                Err(e) => return Err(e),
            }
        }
        // Issue #1728: every path this publish writes becomes a journal line
        // with one flush, before the first of them is written. Enrolled one
        // by one, each new page cost two journal flushes.
        let temporary = |path: &Path| path.with_extension("record-tmp");
        let mut written: Vec<PathBuf> = pages
            .iter()
            .flat_map(|(path, _)| [temporary(path), path.clone()])
            .collect();
        written.extend([temporary(&self.path), self.path.clone()]);
        let select = !Self::selected(&self.path)?;
        if select {
            written.push(self.path.with_extension("selected"));
        }
        fs::enrol_files(&written)?;
        let pages_written = !pages.is_empty();
        for (path, bytes) in pages {
            handed_page(&path, &bytes)?;
        }
        // Issue #1497: the pages were handed to the device one by one; the
        // head's full flush below makes them durable before the new root is
        // selected, so a crash can never select a missing page.
        if pages_written {
            hand_to_device(&staged.directory)?;
        }
        let head = Head {
            format: FORMAT.into(),
            root,
        };
        #[cfg(test)]
        if FAIL_HEAD.with(|v| v.get()) {
            return Err(io::Error::other("injected root selection failure"));
        }
        atomic(&self.path, &serde_json::to_vec(&head).map_err(invalid)?)?;
        if select {
            atomic(&self.path.with_extension("selected"), FORMAT.as_bytes())?;
        }
        self.head = head;
        Ok(())
    }
}
/// REQ-PAP-346 / DET-PAP-341 (issue #1497): an immutable page is handed to
/// the device without a device cache flush. Only `publish` uses it, and only
/// before the head's full flush.
fn handed_page(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    WORK.with(|w| {
        let mut w = w.borrow_mut();
        w.1 += 1;
        w.2 += bytes.len();
    });
    let temporary = path.with_extension("record-tmp");
    fs::write(&temporary, bytes)?;
    hand_to_device(&temporary)?;
    fs::rename(&temporary, path)
}
/// `fsync` without the device cache flush that `sync_all` adds on macOS
/// (`F_FULLFSYNC`). Elsewhere the two are the same durability step.
#[cfg(unix)]
pub(crate) fn hand_to_device(path: &Path) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::File::open(path)?;
    // SAFETY: the descriptor belongs to `file`, which outlives the call.
    if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
// Issue #1169: Windows flushes a file only through a writable handle and
// journals directory entries itself.
#[cfg(not(unix))]
pub(crate) fn hand_to_device(path: &Path) -> io::Result<()> {
    crate::library_fs::sync_path_unwrapped(path)
}
fn atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    WORK.with(|w| {
        let mut w = w.borrow_mut();
        w.1 += 1;
        w.2 += bytes.len();
    });
    #[cfg(test)]
    FULL_FLUSHES.with(|f| f.set(f.get() + 2));
    let temporary = path.with_extension("record-tmp");
    fs::write(&temporary, bytes)?;
    // This descriptor only syncs bytes just enrolled by library_fs.
    crate::library_fs::sync_path_unwrapped(&temporary)?;
    fs::rename(&temporary, path)?;
    crate::library_fs::sync_path_unwrapped(path.parent().ok_or_else(|| invalid("record parent"))?)
}
pub(crate) fn prefix_end(prefix: &str) -> String {
    let mut b = prefix.as_bytes().to_vec();
    *b.last_mut().expect("nonempty record prefix") += 1;
    String::from_utf8(b).expect("ASCII record prefix")
}
#[cfg(test)]
thread_local! {static FULL_FLUSHES:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
/// Issue #1497: full device flushes (`sync_all`) since the last call.
#[cfg(test)]
pub(crate) fn take_full_flushes() -> usize {
    FULL_FLUSHES.with(|f| f.replace(0))
}
#[cfg(test)]
thread_local! {static WORK:std::cell::RefCell<(usize,usize,usize)>=const{std::cell::RefCell::new((0,0,0))};static FAIL_HEAD:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
// Issue #1733: runs once between a reader's root read and its page reads.
#[cfg(test)]
thread_local! {static AFTER_ROOT:std::cell::RefCell<Option<Box<dyn FnOnce()>>>=const{std::cell::RefCell::new(None)};}

#[cfg(test)]
pub(crate) fn take_work() -> (usize, usize, usize) {
    WORK.with(|w| std::mem::take(&mut *w.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Memory(BTreeMap<String, Vec<u8>>);
    impl Nodes for Memory {
        fn load(&self, d: &str) -> io::Result<Vec<u8>> {
            self.0.get(d).cloned().ok_or_else(|| invalid("missing"))
        }
        fn save(&mut self, d: &str, b: Vec<u8>) -> io::Result<()> {
            self.0.insert(d.into(), b);
            Ok(())
        }
    }
    fn value(n: usize) -> Value {
        serde_json::json!({"id":n,"title":format!("Title {n}"),"archived":n.is_multiple_of(2),"zero":0,"empty":""})
    }
    #[test]
    fn ut_pap_628_ordered_records_match_independent_oracle() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: splits, mixed-depth deletion or prefix boundaries
        // silently lose fields, duplicate rows, miscount or return stale values.
        let mut memory = Memory::default();
        let mut oracle = BTreeMap::new();
        for n in 0..10_000 {
            let key = format!("r/{n:06}");
            oracle.insert(key.clone(), value(n));
        }
        let mut root = Tree(&mut memory).build(oracle.clone()).unwrap();
        let mut random = 13u64;
        for step in 0..1000 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let n = (random % 11_000) as usize;
            let key = format!("r/{n:06}");
            let value = if step % 3 == 0 {
                None
            } else {
                Some(value(step))
            };
            match &value {
                Some(v) => {
                    oracle.insert(key.clone(), v.clone());
                }
                None => {
                    oracle.remove(&key);
                }
            }
            let children = Tree(&mut memory)
                .edit(root.as_ref(), &key, value.as_ref(), 0)
                .unwrap();
            root = match children.len() {
                0 => None,
                1 => children.into_iter().next(),
                _ => Some(Tree(&mut memory).save(Node::Branch(children)).unwrap()),
            };
            assert_eq!(
                Tree(&mut memory).get(root.as_ref(), &key, 0).unwrap(),
                oracle.get(&key).cloned()
            );
            let lower = format!("r/{:06}", n.saturating_sub(10));
            let upper = format!("r/{:06}", n + 30);
            let expected: Vec<_> = oracle
                .range(lower.clone()..upper.clone())
                .map(|(k, v)| (k.clone(), v.clone()))
                .take(17)
                .collect();
            let mut rows = Vec::new();
            Tree(&mut memory)
                .range(root.as_ref(), &lower, &upper, 17, &mut rows, 0)
                .unwrap();
            assert_eq!(rows, expected);
            let tree = Tree(&mut memory);
            assert_eq!(
                tree.rank(root.as_ref(), &upper, 0).unwrap()
                    - tree.rank(root.as_ref(), &lower, 0).unwrap(),
                oracle.range(lower..upper).count() as u64
            );
        }
        let mut rows = Vec::new();
        Tree(&mut memory)
            .range(root.as_ref(), "r/", "r0", usize::MAX, &mut rows, 0)
            .unwrap();
        assert_eq!(rows, oracle.into_iter().collect::<Vec<_>>());
        for (key, _) in rows {
            let children = Tree(&mut memory)
                .edit(root.as_ref(), &key, None, 0)
                .unwrap();
            root = children.into_iter().next();
        }
        assert!(root.is_none());
    }
    #[test]
    fn ut_pap_918_publish_flushes_the_device_a_bounded_number_of_times() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-918
        // COUNTEREXAMPLE: every changed page is flushed with its own full
        // device flush (two per page), so an edit touching many leaves needs
        // dozens of them, or a no-op edit still flushes.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("head.json");
        let mut index = RecordIndex::empty(&path);
        index
            .replace_all(
                (0..5_000)
                    .map(|n| (format!("r/{n:06}"), value(n)))
                    .collect(),
                false,
            )
            .unwrap();
        take_full_flushes();
        WORK.with(|w| *w.borrow_mut() = (0, 0, 0));
        // Keys spread over the whole range touch many separate leaves.
        index
            .edit((0..40).map(|n| (format!("r/{:06}", n * 125), Some(value(n + 9_000)))))
            .unwrap();
        let written = WORK.with(|w| w.borrow().1);
        let flushes = take_full_flushes();
        assert!(written > 40, "the edit really wrote many pages: {written}");
        assert_eq!(
            flushes, 2,
            "{written} files written: only the head file and its directory flush the device"
        );
        index
            .edit([("r/000000".to_string(), Some(value(9_000)))])
            .unwrap();
        take_full_flushes();
        index
            .edit([("r/000000".to_string(), Some(value(9_000)))])
            .unwrap();
        assert_eq!(take_full_flushes(), 0, "a no-op edit flushes nothing");
        // The pages written without a full flush of their own are complete.
        let reopened = RecordIndex::open(&path).unwrap();
        for n in 0..40 {
            assert_eq!(
                reopened.get::<Value>(&format!("r/{:06}", n * 125)).unwrap(),
                Some(value(n + 9_000))
            );
        }
        assert_eq!(reopened.count("r/", "r0").unwrap(), 5_000);
    }
    // Needs the library journal's change tracking, which the first Windows
    // release defers (REQ-PAP-413, issue #1164).
    #[cfg(not(windows))]
    #[test]
    fn ut_pap_1079_publish_enrols_all_its_paths_with_one_journal_flush() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1079
        // COUNTEREXAMPLE: every new page costs journal flushes of its own, or
        // a page is written before its path is a durable journal line.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("cache");
        let support = temp.path().join("support");
        std::fs::create_dir_all(root.join("profile")).unwrap();
        let journal = crate::library_fs::Journal::open(&root, &support).unwrap();
        let path = root.join("profile/head.json");
        let mut index = RecordIndex::empty(&path);
        index
            .replace_all(
                (0..5_000)
                    .map(|n| (format!("r/{n:06}"), value(n)))
                    .collect(),
                false,
            )
            .unwrap();
        let acknowledge = || journal.acknowledge(&journal.snapshot().unwrap()).unwrap();
        let durable =
            || std::fs::read_to_string(support.join(".papyrus-library-changes.jsonl")).unwrap();
        let pages = || files(&path);
        acknowledge();
        let before = pages();
        crate::library_fs::take_journal_flushes();
        WORK.with(|w| *w.borrow_mut() = (0, 0, 0));
        index
            .edit((0..40).map(|n| (format!("r/{:06}", n * 125), Some(value(n + 9_000)))))
            .unwrap();
        let written = WORK.with(|w| w.borrow().1);
        assert!(written > 40, "the edit really wrote many pages: {written}");
        assert_eq!(
            crate::library_fs::take_journal_flushes(),
            1,
            "{written} files written with one journal flush"
        );
        let new: Vec<String> = pages().difference(&before).cloned().collect();
        assert_eq!(
            new.len(),
            written - 1,
            "every file but the head is a new page"
        );
        let pending = journal.snapshot().unwrap();
        let lines = durable();
        for page in &new {
            let relative = format!("profile/head.records/{page}");
            assert!(pending.contains_key(Path::new(&relative)), "{relative}");
            assert!(lines.contains(&format!("\"{relative}\"\n")), "{relative}");
        }
        assert!(pending.contains_key(Path::new("profile/head.json")));
        // Paths still pending cost nothing; new pages again cost one flush.
        index
            .edit([("r/000000".to_string(), Some(value(1)))])
            .unwrap();
        assert_eq!(crate::library_fs::take_journal_flushes(), 1);
        index
            .edit([("r/000000".to_string(), Some(value(1)))])
            .unwrap();
        assert_eq!(crate::library_fs::take_journal_flushes(), 0, "a no-op edit");
        // A publish that fails after its pages were written left none of
        // them outside the journal: all were enrolled before the first write.
        acknowledge();
        let before = pages();
        FAIL_HEAD.with(|v| v.set(true));
        let failed = index.edit((0..40).map(|n| (format!("r/{:06}", n * 125), Some(value(n)))));
        FAIL_HEAD.with(|v| v.set(false));
        assert!(failed.is_err());
        assert_eq!(crate::library_fs::take_journal_flushes(), 1);
        let pending = journal.snapshot().unwrap();
        let orphaned: Vec<String> = pages().difference(&before).cloned().collect();
        assert!(orphaned.len() > 40);
        for page in &orphaned {
            assert!(pending.contains_key(Path::new(&format!("profile/head.records/{page}"))));
        }
        // The index still reads its last selected state and edits again.
        assert_eq!(index.get::<Value>("r/000125").unwrap(), Some(value(9_001)));
        index
            .edit([("r/000125".to_string(), Some(value(7)))])
            .unwrap();
        let reopened = RecordIndex::open(&path).unwrap();
        assert_eq!(reopened.get::<Value>("r/000125").unwrap(), Some(value(7)));
        assert_eq!(reopened.count("r/", "r0").unwrap(), 5_000);
    }
    #[test]
    fn ut_pap_628_record_work_and_atomic_root_are_bounded() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a one-record edit or final page/count scans unrelated
        // records, no-op writes a root, or failed selection loses the old store.
        for count in [100, 10_000] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("head.json");
            let mut index = RecordIndex::empty(&path);
            index
                .replace_all(
                    (0..count)
                        .map(|n| (format!("r/{n:06}"), value(n)))
                        .collect(),
                    false,
                )
                .unwrap();
            WORK.with(|w| *w.borrow_mut() = (0, 0, 0));
            assert_eq!(index.count("r/", "r0").unwrap(), count as u64);
            let lower = format!("r/{:06}", count - 20);
            let rows = index.range::<Value>(&lower, "r0", 10).unwrap();
            assert_eq!(rows.len(), 10);
            index
                .edit([(lower.clone(), Some(value(count + 1)))])
                .unwrap();
            let work = WORK.with(|w| *w.borrow());
            assert!(
                work.0 < 80 && work.1 < 15 && work.2 < 150_000,
                "{count}: {work:?}"
            );
            let before = fs::read(&path).unwrap();
            WORK.with(|w| *w.borrow_mut() = (0, 0, 0));
            index
                .edit([
                    (lower.clone(), Some(value(count + 1))),
                    ("missing".into(), None),
                ])
                .unwrap();
            assert_eq!(WORK.with(|w| w.borrow().1), 0);
            assert_eq!(fs::read(&path).unwrap(), before);
            FAIL_HEAD.with(|v| v.set(true));
            assert!(index.edit([(lower.clone(), Some(value(99999)))]).is_err());
            FAIL_HEAD.with(|v| v.set(false));
            assert_eq!(fs::read(&path).unwrap(), before);
            let reopened = RecordIndex::open(&path).unwrap();
            assert_eq!(
                reopened.get::<Value>(&lower).unwrap(),
                Some(value(count + 1))
            );
            assert_eq!(reopened.count("r/", "r0").unwrap(), count as u64);
            let root = reopened.head.root.as_ref().unwrap();
            std::fs::write(
                path.with_extension("records").join(&root.digest),
                b"corrupt",
            )
            .unwrap();
            assert!(RecordIndex::open(&path).is_err());
            std::fs::remove_file(&path).unwrap();
            assert!(RecordIndex::selected(&path).unwrap());
            assert!(RecordIndex::open(&path).is_err());
        }
    }
    #[test]
    fn ut_pap_628_batch_lookup_shares_pages_and_observes_selection() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: 40 neighbouring keys reload their shared path 40
        // times, duplicate or absent keys change results, or stale roots survive.
        for count in [100, 10_000] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("head.json");
            let mut index = RecordIndex::empty(&path);
            let oracle: BTreeMap<_, _> = (0..count)
                .map(|n| (format!("r/{n:06}"), value(n)))
                .collect();
            index.replace_all(oracle.clone(), false).unwrap();
            let keys: Vec<_> = (count - 40..count)
                .rev()
                .map(|n| format!("r/{n:06}"))
                .chain([format!("r/{:06}", count - 1), "absent".into(), "z".into()])
                .collect();
            take_work();
            let found = index.get_many::<Value>(keys.clone()).unwrap();
            let expected: BTreeMap<_, _> = keys
                .iter()
                .filter_map(|k| oracle.get(k).map(|v| (k.clone(), v.clone())))
                .collect();
            assert_eq!(found, expected);
            let work = take_work();
            assert!(
                work.0 <= 5 && work.1 == 0 && work.2 == 0,
                "{count}: {work:?}"
            );
            assert!(index.get_many::<Value>(Vec::new()).unwrap().is_empty());
            assert_eq!(take_work(), (0, 0, 0));
            assert!(index.get_many::<Value>(["".into()]).is_err());
            assert!(index.get_many::<Value>(["x".repeat(1025)]).is_err());
            let key = keys[0].clone();
            let mut other = RecordIndex::open(&path).unwrap();
            other.edit([(key.clone(), Some(value(count + 3)))]).unwrap();
            assert_eq!(
                index.get_many::<Value>([key.clone()]).unwrap(),
                BTreeMap::from([(key.clone(), value(count + 3))])
            );
            let current = other.head.root.as_ref().unwrap();
            std::fs::write(
                path.with_extension("records").join(&current.digest),
                b"corrupt",
            )
            .unwrap();
            assert!(index.get_many::<Value>([key]).is_err());
        }
    }
    #[test]
    fn ut_pap_628_record_bounds_and_selection_refuse_corruption() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: forged counts/ordering or an unknown selection is
        // trusted, or empty and zero-limit ranges invent records.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("head.json");
        let mut index = RecordIndex::empty(&path);
        assert_eq!(index.count("a/", "a0").unwrap(), 0);
        assert!(index.range::<Value>("a/", "a0", 0).unwrap().is_empty());
        assert!(index.get::<Value>("absent").unwrap().is_none());
        assert!(index.edit([("".into(), Some(Value::Null))]).is_err());
        assert!(index.edit([("x".repeat(1025), Some(Value::Null))]).is_err());
        index.edit([("a/1".into(), Some(Value::Null))]).unwrap();
        let mut head = index.head.clone();
        head.root.as_mut().unwrap().count = 2;
        std::fs::write(&path, serde_json::to_vec(&head).unwrap()).unwrap();
        assert!(RecordIndex::open(&path).is_err());
        std::fs::write(path.with_extension("selected"), b"unknown").unwrap();
        assert!(RecordIndex::selected(&path).is_err());
        let unordered = Node::Leaf(vec![("b".into(), Value::Null), ("a".into(), Value::Null)]);
        assert!(unordered.summary("f".repeat(64)).is_err());
    }

    /// Issue #1733: the digests the selected root reaches, walked without `sweep`.
    fn reachable(path: &Path) -> BTreeSet<String> {
        let head: Head = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let directory = path.with_extension("records");
        let mut reached = BTreeSet::new();
        let mut todo: Vec<String> = head.root.into_iter().map(|c| c.digest).collect();
        while let Some(digest) = todo.pop() {
            let bytes = std::fs::read(directory.join(&digest)).unwrap();
            assert_eq!(bytes_digest(&bytes), digest);
            if let Node::Branch(children) = serde_json::from_slice(&bytes).unwrap() {
                todo.extend(children.into_iter().map(|c| c.digest));
            }
            reached.insert(digest);
        }
        reached
    }
    fn files(path: &Path) -> BTreeSet<String> {
        std::fs::read_dir(path.with_extension("records"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
    fn edited(path: &Path) -> (RecordIndex, BTreeMap<String, Value>) {
        let mut oracle: BTreeMap<String, Value> = (0..5_000)
            .map(|n| (format!("r/{n:06}"), value(n)))
            .collect();
        let mut index = RecordIndex::empty(path);
        index.replace_all(oracle.clone(), false).unwrap();
        let mut random = 7u64;
        for step in 0..60 {
            let mut batch = Vec::new();
            for _ in 0..5 {
                random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                let key = format!("r/{:06}", (random >> 33) % 5_500);
                let change = (step % 4 != 0).then(|| value(step + 10_000));
                match &change {
                    Some(v) => oracle.insert(key.clone(), v.clone()),
                    None => oracle.remove(&key),
                };
                batch.push((key, change));
            }
            index.edit(batch).unwrap();
        }
        (index, oracle)
    }
    #[test]
    fn ut_pap_1074_sweep_removes_exactly_the_unreachable_pages() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1074
        // COUNTEREXAMPLE: the sweep removes a page the root reaches, or
        // leaves replaced pages (or an interrupted publish) behind.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("head.json");
        let (index, oracle) = edited(&path);
        let reached = reachable(&path);
        let before = files(&path);
        assert!(
            before.len() > reached.len() + 100,
            "edits left replaced pages: {} files, {} reached",
            before.len(),
            reached.len()
        );
        let records = path.with_extension("records");
        let interrupted = format!("{}.record-tmp", "a".repeat(64));
        std::fs::write(records.join(&interrupted), b"half").unwrap();
        std::fs::write(records.join("notes.txt"), b"not a page").unwrap();
        std::fs::create_dir(records.join("b".repeat(64))).unwrap();
        // A limited sweep removes exactly that many and never a reached page.
        assert_eq!(index.sweep(0).unwrap(), 0);
        assert_eq!(index.sweep(40).unwrap(), 40);
        assert_eq!(files(&path).len(), before.len() + 3 - 40);
        assert_eq!(reachable(&path), reached);
        let removed = 40 + index.sweep(usize::MAX).unwrap();
        assert_eq!(removed, before.len() - reached.len() + 1);
        let mut kept = reached.clone();
        kept.extend(["notes.txt".to_string(), "b".repeat(64)]);
        assert_eq!(files(&path), kept);
        assert_eq!(
            reachable(&path),
            reached,
            "every reached page still verifies"
        );
        let reopened = RecordIndex::open(&path).unwrap();
        assert_eq!(
            reopened
                .range::<Value>("r/", "r0", usize::MAX)
                .unwrap()
                .into_iter()
                .collect::<BTreeMap<_, _>>(),
            oracle
        );
        assert_eq!(reopened.count("r/", "r0").unwrap(), oracle.len() as u64);
        assert_eq!(
            index.sweep(usize::MAX).unwrap(),
            0,
            "nothing is left to remove"
        );
        assert_eq!(files(&path), kept);
        // An index emptied record by record keeps no page.
        let mut emptied = RecordIndex::open(&path).unwrap();
        emptied
            .edit(oracle.keys().map(|key| (key.clone(), None)))
            .unwrap();
        assert!(emptied.sweep(usize::MAX).unwrap() >= reached.len());
        assert_eq!(
            files(&path),
            BTreeSet::from(["notes.txt".to_string(), "b".repeat(64)])
        );
        // Memory-only and never-selected indexes have nothing on disk to sweep.
        let other = dir.path().join("other.json");
        let mut memory = RecordIndex::empty(&other);
        memory
            .replace_all([("k".to_string(), value(1))].into(), true)
            .unwrap();
        assert_eq!(memory.sweep(usize::MAX).unwrap(), 0);
        assert_eq!(RecordIndex::empty(&other).sweep(usize::MAX).unwrap(), 0);
    }
    #[test]
    fn ut_pap_1074_sweep_refuses_a_damaged_index() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1074
        // COUNTEREXAMPLE: with a reachable page missing or altered the sweep
        // still removes files, so the damage can no longer be repaired from them.
        for damage in ["missing", "altered"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("head.json");
            let (index, _) = edited(&path);
            let victim = path
                .with_extension("records")
                .join(reachable(&path).into_iter().next_back().unwrap());
            if damage == "missing" {
                std::fs::remove_file(&victim).unwrap();
            } else {
                std::fs::write(&victim, b"{}").unwrap();
            }
            let before = files(&path);
            assert!(index.sweep(usize::MAX).is_err(), "{damage}");
            assert_eq!(files(&path), before, "{damage}: nothing was removed");
        }
    }
    #[test]
    fn ut_pap_1074_readers_and_writers_of_one_file_survive_a_sweep() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1074
        // COUNTEREXAMPLE: a reader fails because the pages of the root it
        // started from were swept, or two instances of one file lose an edit.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("head.json");
        let (reader, _) = edited(&path);
        // Between the reader's root read and its page reads, another instance
        // of the same file rewrites every leaf and sweeps the old pages.
        let interleave = |round: usize| {
            let path = path.clone();
            AFTER_ROOT.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move || {
                    let mut writer = RecordIndex::open(&path).unwrap();
                    writer
                        .edit(
                            (0..5_000)
                                .step_by(16)
                                .map(|n| (format!("r/{n:06}"), Some(value(round * 100_000 + n)))),
                        )
                        .unwrap();
                    assert!(writer.sweep(usize::MAX).unwrap() > 0);
                }))
            });
        };
        interleave(1);
        assert_eq!(
            reader.get::<Value>("r/000016").unwrap(),
            Some(value(100_016))
        );
        interleave(2);
        assert_eq!(
            reader
                .get_many::<Value>(["r/000000".to_string(), "r/004992".to_string()])
                .unwrap(),
            BTreeMap::from([
                ("r/000000".to_string(), value(200_000)),
                ("r/004992".to_string(), value(204_992))
            ])
        );
        interleave(3);
        let rows = reader.range::<Value>("r/000000", "r/000001", 5).unwrap();
        assert_eq!(rows, vec![("r/000000".to_string(), value(300_000))]);
        interleave(4);
        let all = reader.count("r/", "r0").unwrap();
        assert_eq!(
            all,
            RecordIndex::open(&path).unwrap().count("r/", "r0").unwrap()
        );
        assert!(
            AFTER_ROOT.with(|hook| hook.borrow().is_none()),
            "every hook ran"
        );
        // Two instances editing in turn lose nothing.
        let mut first = RecordIndex::open(&path).unwrap();
        let mut second = RecordIndex::open(&path).unwrap();
        for n in 0..20 {
            let writer = if n % 2 == 0 { &mut first } else { &mut second };
            writer
                .edit([(format!("t/{n:02}"), Some(value(n)))])
                .unwrap();
        }
        assert_eq!(first.count("t/", "t0").unwrap(), 20);
        // Nor do instances editing at the same time, on other threads.
        let writers: Vec<_> = (0..4)
            .map(|thread| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut writer = RecordIndex::open(&path).unwrap();
                    for n in 0..25 {
                        writer
                            .edit([(format!("u/{thread}-{n:02}"), Some(value(n)))])
                            .unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        assert_eq!(first.count("u/", "u0").unwrap(), 100);
        // A page missing under an unchanged root is a real error.
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1074
        // COUNTEREXAMPLE: scanning only "r/".."t0" misses a deleted "u/" leaf page.
        let victim = path
            .with_extension("records")
            .join(reachable(&path).into_iter().next().unwrap());
        std::fs::remove_file(victim).unwrap();
        let error = reader.range::<Value>("r/", "u0", usize::MAX).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
