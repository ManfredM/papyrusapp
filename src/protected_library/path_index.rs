//! DET-PAP-341: immutable authenticated lookup without whole-manifest rewrites.
//! A compressed radix tree has at most 256 branch decisions for any path.

use super::{validate_manifest_path, Entry};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

type EntryChange = (Option<Entry>, Option<Entry>);

pub(crate) trait NodeStore {
    fn load(&mut self, digest: &str) -> Result<Vec<u8>, String>;
    fn save(&mut self, digest: &str, bytes: &[u8]) -> Result<(), String>;
}

/// Issue #1562: a run of index edits held in memory. Each `set` rewrites the
/// nodes from the root to one page, and the next `set` replaces most of them
/// again; only the nodes the final root reaches are ever read. `persist`
/// saves exactly those, so a commit of many paths writes and publishes the
/// final tree instead of every intermediate root.
pub(crate) struct Deferred<'a, S: NodeStore> {
    inner: &'a mut S,
    fresh: std::collections::BTreeMap<String, Vec<u8>>,
    /// `settle` drops superseded nodes once more than this many are held.
    limit: usize,
    base_limit: usize,
}

/// Unsaved nodes held before superseded ones are dropped: a few megabytes.
const DEFERRED_NODES: usize = 4096;

impl<'a, S: NodeStore> Deferred<'a, S> {
    pub(crate) fn new(inner: &'a mut S) -> Self {
        Self::with_limit(inner, DEFERRED_NODES)
    }

    fn with_limit(inner: &'a mut S, limit: usize) -> Self {
        Self {
            inner,
            fresh: Default::default(),
            limit,
            base_limit: limit,
        }
    }

    /// Unsaved nodes reachable from `root`, without touching the store.
    fn reachable(&self, root: Option<&str>) -> Result<std::collections::BTreeSet<String>, String> {
        let mut kept = std::collections::BTreeSet::new();
        let mut todo: Vec<String> = root.map(str::to_owned).into_iter().collect();
        while let Some(digest) = todo.pop() {
            let Some(bytes) = self.fresh.get(&digest) else {
                continue;
            };
            if let Node::Branch { left, right, .. } =
                serde_json::from_slice(bytes).map_err(|e| format!("invalid index node: {e}"))?
            {
                todo.push(left);
                todo.push(right);
            }
            kept.insert(digest);
        }
        Ok(kept)
    }

    /// Call after each edit with the current root. Memory stays bounded by the
    /// changed part of the final tree, however many paths one commit carries:
    /// when the held nodes pass the limit, those the root no longer reaches
    /// are dropped, and the limit becomes twice what remained (so the walks
    /// together cost no more than the edits).
    pub(crate) fn settle(&mut self, root: Option<&str>) -> Result<(), String> {
        if self.fresh.len() <= self.limit {
            return Ok(());
        }
        let kept = self.reachable(root)?;
        self.fresh.retain(|digest, _| kept.contains(digest));
        self.limit = self.base_limit.max(kept.len() * 2);
        Ok(())
    }

    /// Save every unsaved node reachable from `root`, parents after children
    /// are not required: nothing selects `root` until the caller publishes it.
    pub(crate) fn persist(mut self, root: Option<&str>) -> Result<(), String> {
        let mut todo: Vec<String> = root.map(str::to_owned).into_iter().collect();
        while let Some(digest) = todo.pop() {
            // A node that is not fresh was saved before this run, and so was
            // everything below it.
            let Some(bytes) = self.fresh.remove(&digest) else {
                continue;
            };
            if let Node::Branch { left, right, .. } =
                serde_json::from_slice(&bytes).map_err(|e| format!("invalid index node: {e}"))?
            {
                todo.push(left);
                todo.push(right);
            }
            self.inner.save(&digest, &bytes)?;
        }
        Ok(())
    }
}

impl<S: NodeStore> NodeStore for Deferred<'_, S> {
    fn load(&mut self, digest: &str) -> Result<Vec<u8>, String> {
        match self.fresh.get(digest) {
            Some(bytes) => Ok(bytes.clone()),
            None => self.inner.load(digest),
        }
    }
    fn save(&mut self, digest: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes_digest(bytes) != digest {
            return Err("cannot stage an incorrectly addressed index node".into());
        }
        self.fresh.insert(digest.into(), bytes.into());
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Node {
    // Read compatibility only; new writes always use bounded pages.
    Leaf {
        entry: Entry,
    },
    Page {
        entries: Vec<Entry>,
    },
    Branch {
        bit: u16,
        key: String,
        left: String,
        right: String,
    },
}

impl Node {
    fn key(&self) -> String {
        match self {
            Self::Leaf { entry } => path_key(&entry.path),
            Self::Page { entries } => path_key(&entries[0].path),
            Self::Branch { key, .. } => key.clone(),
        }
    }

    fn bit(&self) -> u16 {
        match self {
            Self::Leaf { .. } => 256,
            Self::Page { entries } => divergence(
                &path_key(&entries[0].path),
                &path_key(&entries[entries.len() - 1].path),
            ),
            Self::Branch { bit, .. } => *bit,
        }
    }
}

pub(crate) fn bytes_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn path_key(path: &str) -> String {
    bytes_digest(path.to_lowercase().as_bytes())
}

pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn direction(key: &str, bit: u16) -> bool {
    let nibble = key.as_bytes()[usize::from(bit / 4)];
    let value = if nibble <= b'9' {
        nibble - b'0'
    } else {
        nibble - b'a' + 10
    };
    value & (8 >> (bit % 4)) != 0
}

fn divergence(left: &str, right: &str) -> u16 {
    (0..256)
        .find(|bit| direction(left, *bit) != direction(right, *bit))
        .unwrap_or(256)
}

pub(crate) struct PathIndex<'a, S: NodeStore> {
    store: &'a mut S,
}

impl<'a, S: NodeStore> PathIndex<'a, S> {
    pub(crate) fn new(store: &'a mut S) -> Self {
        Self { store }
    }

    pub(crate) fn build(&mut self, entries: Vec<Entry>) -> Result<Option<String>, String> {
        let mut keyed = Vec::with_capacity(entries.len());
        for entry in entries {
            validate_manifest_path(&entry.path)?;
            if !valid_digest(&entry.sha256) {
                return Err("invalid indexed object digest".into());
            }
            keyed.push((path_key(&entry.path), entry));
        }
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        if keyed.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err("two durable paths collide after normalization".into());
        }
        if keyed.is_empty() {
            Ok(None)
        } else {
            self.build_range(&keyed).map(Some)
        }
    }

    fn build_range(&mut self, entries: &[(String, Entry)]) -> Result<String, String> {
        if entries.len() <= 32 {
            return self.write(&Node::Page {
                entries: entries.iter().map(|(_, entry)| entry.clone()).collect(),
            });
        }
        let key = &entries[0].0;
        let bit = divergence(key, &entries[entries.len() - 1].0);
        let split = entries.partition_point(|(key, _)| !direction(key, bit));
        let left = self.build_range(&entries[..split])?;
        let right = self.build_range(&entries[split..])?;
        self.write(&Node::Branch {
            bit,
            key: key.clone(),
            left,
            right,
        })
    }

    fn read(&mut self, digest: &str, parent_bit: Option<u16>) -> Result<Node, String> {
        if !valid_digest(digest) {
            return Err("invalid authenticated index address".into());
        }
        let bytes = self.store.load(digest)?;
        if bytes_digest(&bytes) != digest {
            return Err("authenticated index digest mismatch".into());
        }
        let node: Node =
            serde_json::from_slice(&bytes).map_err(|e| format!("invalid index node: {e}"))?;
        match &node {
            Node::Leaf { entry } => {
                validate_manifest_path(&entry.path)?;
                if !valid_digest(&entry.sha256) {
                    return Err("invalid indexed object digest".into());
                }
            }
            Node::Page { entries } => {
                if entries.is_empty() || entries.len() > 32 {
                    return Err("invalid authenticated index page size".into());
                }
                let mut previous = None;
                for entry in entries {
                    validate_manifest_path(&entry.path)?;
                    if !valid_digest(&entry.sha256) {
                        return Err("invalid indexed object digest".into());
                    }
                    let key = path_key(&entry.path);
                    if previous.as_ref().is_some_and(|previous| previous >= &key) {
                        return Err("index page keys collide or are not ordered".into());
                    }
                    previous = Some(key);
                }
                if parent_bit.is_some_and(|parent| node.bit() <= parent) {
                    return Err("index page crosses its parent branch".into());
                }
            }
            Node::Branch {
                bit,
                key,
                left,
                right,
            } => {
                if *bit >= 256
                    || parent_bit.is_some_and(|parent| *bit <= parent)
                    || !valid_digest(key)
                    || !valid_digest(left)
                    || !valid_digest(right)
                    || left == right
                {
                    return Err("invalid authenticated index branch".into());
                }
            }
        }
        Ok(node)
    }

    fn write(&mut self, node: &Node) -> Result<String, String> {
        let bytes = serde_json::to_vec(node).map_err(|e| e.to_string())?;
        let digest = bytes_digest(&bytes);
        self.store.save(&digest, &bytes)?;
        Ok(digest)
    }

    pub(crate) fn get(&mut self, root: Option<&str>, path: &str) -> Result<Option<Entry>, String> {
        validate_manifest_path(path)?;
        let key = path_key(path);
        let mut cursor = root.map(str::to_owned);
        let mut parent = None;
        while let Some(digest) = cursor {
            match self.read(&digest, parent)? {
                Node::Leaf { entry } => {
                    if entry.path == path {
                        return Ok(Some(entry));
                    }
                    if entry.path.to_lowercase() == path.to_lowercase() {
                        return Err("two durable paths collide after normalization".into());
                    }
                    return Ok(None);
                }
                Node::Page { entries } => {
                    for entry in entries {
                        if entry.path == path {
                            return Ok(Some(entry));
                        }
                        if entry.path.to_lowercase() == path.to_lowercase() {
                            return Err("two durable paths collide after normalization".into());
                        }
                    }
                    return Ok(None);
                }
                Node::Branch {
                    bit,
                    key: prefix,
                    left,
                    right,
                } => {
                    if divergence(&key, &prefix) < bit {
                        return Ok(None);
                    }
                    cursor = Some(if direction(&key, bit) { right } else { left });
                    parent = Some(bit);
                }
            }
        }
        Ok(None)
    }

    /// Returns the same root without writing anything for an identical entry
    /// or deletion of an absent path. Siblings are opaque authenticated hashes.
    pub(crate) fn set(
        &mut self,
        root: Option<&str>,
        path: &str,
        entry: Option<Entry>,
    ) -> Result<Option<String>, String> {
        validate_manifest_path(path)?;
        if entry
            .as_ref()
            .is_some_and(|e| e.path != path || !valid_digest(&e.sha256))
        {
            return Err("indexed entry does not match its path or digest".into());
        }
        let key = path_key(path);
        self.edit(root, path, &key, entry.as_ref(), None)
    }

    fn edit(
        &mut self,
        root: Option<&str>,
        path: &str,
        key: &str,
        entry: Option<&Entry>,
        parent: Option<u16>,
    ) -> Result<Option<String>, String> {
        let Some(digest) = root else {
            return entry
                .map(|entry| {
                    self.write(&Node::Page {
                        entries: vec![entry.clone()],
                    })
                })
                .transpose();
        };
        let node = self.read(digest, parent)?;
        let group = match &node {
            Node::Leaf { entry } => Some(vec![entry.clone()]),
            Node::Page { entries } => Some(entries.clone()),
            Node::Branch { .. } => None,
        };
        if let Some(mut entries) = group {
            let position = entries.iter().position(|old| path_key(&old.path) == key);
            if let Some(position) = position {
                if entries[position].path != path {
                    return Err("two durable paths collide after normalization".into());
                }
                if entry == Some(&entries[position]) {
                    return Ok(Some(digest.into()));
                }
                entries.remove(position);
            } else if entry.is_none() {
                return Ok(Some(digest.into()));
            }
            if let Some(entry) = entry {
                entries.push(entry.clone());
            }
            return self.build(entries);
        }
        let split = divergence(key, &node.key());
        if split < node.bit() {
            let Some(entry) = entry else {
                return Ok(Some(digest.into()));
            };
            let added = self.write(&Node::Page {
                entries: vec![entry.clone()],
            })?;
            let (left, right) = if direction(key, split) {
                (digest.into(), added)
            } else {
                (added, digest.into())
            };
            return self
                .write(&Node::Branch {
                    bit: split,
                    key: key.into(),
                    left,
                    right,
                })
                .map(Some);
        }
        match node {
            Node::Leaf { .. } | Node::Page { .. } => unreachable!("leaf group handled above"),
            Node::Branch {
                bit,
                key: prefix,
                left,
                right,
            } => {
                let goes_right = direction(key, bit);
                let child = if goes_right { &right } else { &left };
                let updated = self.edit(Some(child), path, key, entry, Some(bit))?;
                if updated.as_deref() == Some(child) {
                    return Ok(Some(digest.into()));
                }
                let Some(updated) = updated else {
                    return Ok(Some(if goes_right { left } else { right }));
                };
                let (left, right) = if goes_right {
                    (left, updated)
                } else {
                    (updated, right)
                };
                self.write(&Node::Branch {
                    bit,
                    key: prefix,
                    left,
                    right,
                })
                .map(Some)
            }
        }
    }

    pub(crate) fn entries(&mut self, root: Option<&str>) -> Result<Vec<Entry>, String> {
        let mut result = Vec::new();
        self.walk(root, None, &mut result)?;
        result.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(result)
    }

    fn walk(
        &mut self,
        root: Option<&str>,
        parent: Option<u16>,
        result: &mut Vec<Entry>,
    ) -> Result<(), String> {
        if let Some(root) = root {
            match self.read(root, parent)? {
                Node::Leaf { entry } => result.push(entry),
                Node::Page { entries } => result.extend(entries),
                Node::Branch {
                    bit, left, right, ..
                } => {
                    self.walk(Some(&left), Some(bit), result)?;
                    self.walk(Some(&right), Some(bit), result)?;
                }
            }
        }
        Ok(())
    }

    /// REQ-PAP-346 / DET-PAP-341 (issue #1733): add every node `root` reaches
    /// to `nodes` and every object its entries name to `objects`. A node
    /// already in `nodes` is not read again, nor anything below it, so
    /// trees that share most of their nodes cost only their differences.
    pub(crate) fn mark(
        &mut self,
        root: Option<&str>,
        nodes: &mut std::collections::BTreeSet<String>,
        objects: &mut std::collections::BTreeSet<String>,
    ) -> Result<(), String> {
        let mut todo: Vec<(String, Option<u16>)> = root
            .map(|root| (root.to_owned(), None))
            .into_iter()
            .collect();
        while let Some((digest, parent)) = todo.pop() {
            if nodes.contains(&digest) {
                continue;
            }
            match self.read(&digest, parent)? {
                Node::Leaf { entry } => {
                    objects.insert(entry.sha256);
                }
                Node::Page { entries } => {
                    objects.extend(entries.into_iter().map(|entry| entry.sha256));
                }
                Node::Branch {
                    bit, left, right, ..
                } => {
                    todo.push((left, Some(bit)));
                    todo.push((right, Some(bit)));
                }
            }
            nodes.insert(digest);
        }
        Ok(())
    }

    /// Traverse only unequal subtrees, including when insertion/removal adds
    /// or collapses a branch above the old root.
    pub(crate) fn changes(
        &mut self,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Result<Vec<EntryChange>, String> {
        let mut result = Vec::new();
        self.diff(before, after, None, &mut result)?;
        Ok(result)
    }

    fn diff(
        &mut self,
        before: Option<&str>,
        after: Option<&str>,
        parent: Option<u16>,
        result: &mut Vec<EntryChange>,
    ) -> Result<(), String> {
        if before == after {
            return Ok(());
        }
        let (Some(before), Some(after)) = (before, after) else {
            let mut entries = Vec::new();
            self.walk(before.or(after), parent, &mut entries)?;
            result.extend(entries.into_iter().map(|entry| {
                if before.is_some() {
                    (Some(entry), None)
                } else {
                    (None, Some(entry))
                }
            }));
            return Ok(());
        };
        let old = self.read(before, parent)?;
        let new = self.read(after, parent)?;
        if !matches!(&old, Node::Branch { .. }) || !matches!(&new, Node::Branch { .. }) {
            let old_entries = self.entries(Some(before))?;
            let new_entries = self.entries(Some(after))?;
            let mut pairs =
                std::collections::BTreeMap::<String, (Option<Entry>, Option<Entry>)>::new();
            for entry in old_entries {
                let key = path_key(&entry.path);
                pairs.entry(key).or_default().0 = Some(entry);
            }
            for entry in new_entries {
                let key = path_key(&entry.path);
                pairs.entry(key).or_default().1 = Some(entry);
            }
            for (_, (before, after)) in pairs {
                if before
                    .as_ref()
                    .zip(after.as_ref())
                    .is_some_and(|(a, b)| a.path != b.path)
                {
                    return Err("two durable paths collide after normalization".into());
                }
                if before != after {
                    result.push((before, after));
                }
            }
            return Ok(());
        }
        let split = divergence(&old.key(), &new.key());
        if split < old.bit().min(new.bit()) {
            self.diff(Some(before), None, parent, result)?;
            return self.diff(None, Some(after), parent, result);
        }
        match (&old, &new) {
            (Node::Leaf { entry: left }, Node::Leaf { entry: right }) => {
                if left.path != right.path {
                    return Err("two durable paths collide after normalization".into());
                }
                result.push((Some(left.clone()), Some(right.clone())));
                Ok(())
            }
            (
                Node::Branch {
                    bit: a,
                    left: al,
                    right: ar,
                    ..
                },
                Node::Branch {
                    bit: b,
                    left: bl,
                    right: br,
                    ..
                },
            ) if a == b => {
                self.diff(Some(al), Some(bl), Some(*a), result)?;
                self.diff(Some(ar), Some(br), Some(*a), result)
            }
            (
                Node::Branch {
                    bit, left, right, ..
                },
                _,
            ) if old.bit() < new.bit() => {
                let (same, removed) = if direction(&new.key(), *bit) {
                    (right, left)
                } else {
                    (left, right)
                };
                self.diff(Some(same), Some(after), Some(*bit), result)?;
                self.diff(Some(removed), None, Some(*bit), result)
            }
            (
                _,
                Node::Branch {
                    bit, left, right, ..
                },
            ) => {
                let (same, added) = if direction(&old.key(), *bit) {
                    (right, left)
                } else {
                    (left, right)
                };
                self.diff(Some(before), Some(same), Some(*bit), result)?;
                self.diff(None, Some(added), Some(*bit), result)
            }
            _ => Err("inconsistent authenticated index structure".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Memory {
        nodes: BTreeMap<String, Vec<u8>>,
        reads: usize,
        writes: usize,
    }
    impl NodeStore for Memory {
        fn load(&mut self, digest: &str) -> Result<Vec<u8>, String> {
            self.reads += 1;
            self.nodes
                .get(digest)
                .cloned()
                .ok_or_else(|| "missing index node".into())
        }
        fn save(&mut self, digest: &str, bytes: &[u8]) -> Result<(), String> {
            self.writes += 1;
            self.nodes.insert(digest.into(), bytes.into());
            Ok(())
        }
    }
    fn entry(n: usize) -> Entry {
        Entry {
            path: format!("identities/person/documents/{n}/sources.json"),
            role: "identity".into(),
            length: 791 + n as u64,
            sha256: bytes_digest(format!("payload {n}").as_bytes()),
        }
    }
    fn assert_entry(actual: &Entry, expected: &Entry) {
        assert_eq!(actual.path, expected.path, "path");
        assert_eq!(actual.role, expected.role, "role");
        assert_eq!(actual.length, expected.length, "length");
        assert_eq!(actual.sha256, expected.sha256, "sha256");
    }

    #[test]
    fn ut_pap_948_a_run_of_index_edits_saves_only_the_final_tree() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-948
        // COUNTEREXAMPLE: a commit of many changed paths saves and publishes
        // every intermediate root (issue #1562), a node of the final tree is
        // never saved, or the deferred run selects a different root.
        let mut direct = Memory::default();
        let base = PathIndex::new(&mut direct)
            .build((0..20_000).map(entry).collect())
            .unwrap();
        let mut deferred = Memory {
            nodes: direct.nodes.clone(),
            ..Memory::default()
        };
        let changes: Vec<(String, Option<Entry>)> = (0..6000usize)
            .map(|n| match n % 3 {
                0 => (entry(n).path, None),
                1 => {
                    let mut changed = entry(n);
                    changed.length += 1;
                    (changed.path.clone(), Some(changed))
                }
                _ => (entry(50_000 + n).path, Some(entry(50_000 + n))),
            })
            .collect();
        let mut expected = base.clone();
        direct.writes = 0;
        for (path, change) in &changes {
            expected = PathIndex::new(&mut direct)
                .set(expected.as_deref(), path, change.clone())
                .unwrap();
        }
        let known: std::collections::BTreeSet<String> = deferred.nodes.keys().cloned().collect();
        // A small limit makes this run drop superseded nodes many times.
        let mut run = Deferred::with_limit(&mut deferred, 64);
        let mut root = base.clone();
        for (step, (path, change)) in changes.iter().enumerate() {
            root = PathIndex::new(&mut run)
                .set(root.as_deref(), path, change.clone())
                .unwrap();
            run.settle(root.as_deref()).unwrap();
            // Held nodes never pass the limit, which is at most twice the
            // changed part of the tree.
            assert!(
                run.fresh.len() <= run.limit,
                "{} > {}",
                run.fresh.len(),
                run.limit
            );
            if step % 250 == 0 {
                let live = run.reachable(root.as_deref()).unwrap().len();
                assert!(
                    run.limit <= 64.max(live * 2 + 64),
                    "limit {} live {live}",
                    run.limit
                );
            }
        }
        run.persist(root.as_deref()).unwrap();
        assert_eq!(root, expected, "the deferred run selects the same root");
        // Every node the final root reaches is in the store, and nothing else is new.
        let mut reachable = std::collections::BTreeSet::new();
        let mut todo = vec![root.clone().unwrap()];
        while let Some(digest) = todo.pop() {
            let bytes = deferred
                .nodes
                .get(&digest)
                .expect("reachable node was saved");
            if let Node::Branch { left, right, .. } = serde_json::from_slice(bytes).unwrap() {
                todo.extend([left, right]);
            }
            reachable.insert(digest);
        }
        let added: std::collections::BTreeSet<String> = deferred
            .nodes
            .keys()
            .filter(|digest| !known.contains(*digest))
            .cloned()
            .collect();
        assert!(added.is_subset(&reachable), "an unreachable node was saved");
        assert_eq!(deferred.writes, added.len());
        assert!(
            deferred.writes * 4 < direct.writes,
            "deferred {} direct {}",
            deferred.writes,
            direct.writes
        );
        for (path, change) in &changes {
            let found = PathIndex::new(&mut deferred)
                .get(root.as_deref(), path)
                .unwrap();
            assert_eq!(
                found.as_ref().map(|e| e.length),
                change.as_ref().map(|e| e.length)
            );
        }
    }

    #[test]
    fn ut_pap_628_initial_index_writes_only_final_nodes() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: initial migration uploads every intermediate root
        // created by repeated insertion instead of only its final index nodes.
        for count in [0usize, 1, 8, 31, 32, 33, 64, 4096] {
            let entries = (0..count).map(entry).collect::<Vec<_>>();
            let mut store = Memory::default();
            let root = PathIndex::new(&mut store).build(entries.clone()).unwrap();
            assert!(
                store.writes
                    <= if count == 0 {
                        0
                    } else if count <= 32 {
                        1
                    } else {
                        count / 4
                    },
                "bounded pages: {} nodes for {count} entries",
                store.writes
            );
            assert_eq!(store.reads, 0);
            assert!(
                store.nodes.values().all(|bytes| !matches!(
                    serde_json::from_slice::<Node>(bytes).unwrap(),
                    Node::Leaf { .. }
                )),
                "new construction never emits legacy leaf nodes"
            );
            for expected in &entries {
                assert_entry(
                    &PathIndex::new(&mut store)
                        .get(root.as_deref(), &expected.path)
                        .unwrap()
                        .unwrap(),
                    expected,
                );
            }
            let mut reverse = Memory::default();
            assert_eq!(
                PathIndex::new(&mut reverse)
                    .build(entries.into_iter().rev().collect())
                    .unwrap(),
                root
            );
        }
        let mut store = Memory::default();
        let first = entry(0);
        let mut collision = first.clone();
        collision.path = collision.path.to_uppercase();
        assert!(PathIndex::new(&mut store)
            .build(vec![first, collision])
            .is_err());
        assert_eq!(store.writes, 0);
    }

    #[test]
    fn ut_pap_628_index_updates_are_bounded_and_complete() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: changing one context flag serializes or reads every unrelated entry, or loses an Entry field.
        for size in [8, 4096] {
            let mut store = Memory::default();
            let mut root = None;
            for n in 0..size {
                let item = entry(n);
                root = PathIndex::new(&mut store)
                    .set(root.as_deref(), &item.path, Some(item.clone()))
                    .unwrap();
            }
            let original = root.clone();
            let item = entry(3);
            store.reads = 0;
            store.writes = 0;
            assert_eq!(
                PathIndex::new(&mut store)
                    .set(root.as_deref(), &item.path, Some(item.clone()))
                    .unwrap(),
                root
            );
            assert_eq!(store.writes, 0, "no-op writes");
            assert!(store.reads <= 257, "no-op metadata reads");
            let changed = Entry {
                length: 9173,
                sha256: bytes_digest(b"changed"),
                role: "changed-role".into(),
                ..item.clone()
            };
            store.reads = 0;
            store.writes = 0;
            root = PathIndex::new(&mut store)
                .set(root.as_deref(), &changed.path, Some(changed.clone()))
                .unwrap();
            assert!(store.reads <= 257, "bounded reads: {}", store.reads);
            assert!(store.writes <= 257, "bounded writes: {}", store.writes);
            assert_entry(
                &PathIndex::new(&mut store)
                    .get(root.as_deref(), &changed.path)
                    .unwrap()
                    .unwrap(),
                &changed,
            );
            assert_entry(
                &PathIndex::new(&mut store)
                    .get(original.as_deref(), &item.path)
                    .unwrap()
                    .unwrap(),
                &item,
            );
            store.reads = 0;
            let delta = PathIndex::new(&mut store)
                .changes(original.as_deref(), root.as_deref())
                .unwrap();
            assert_eq!(delta.len(), 1);
            assert_entry(delta[0].0.as_ref().unwrap(), &item);
            assert_entry(delta[0].1.as_ref().unwrap(), &changed);
            assert!(store.reads <= 514, "bounded diff reads: {}", store.reads);
            let removed = PathIndex::new(&mut store)
                .set(root.as_deref(), &item.path, None)
                .unwrap();
            assert!(PathIndex::new(&mut store)
                .get(removed.as_deref(), &item.path)
                .unwrap()
                .is_none());
            let delta = PathIndex::new(&mut store)
                .changes(root.as_deref(), removed.as_deref())
                .unwrap();
            assert_eq!(delta.len(), 1);
            assert_entry(delta[0].0.as_ref().unwrap(), &changed);
            assert!(delta[0].1.is_none());
            store.writes = 0;
            assert_eq!(
                PathIndex::new(&mut store)
                    .set(removed.as_deref(), &item.path, None)
                    .unwrap(),
                removed
            );
            assert_eq!(store.writes, 0);
        }
    }

    #[test]
    fn ut_pap_628_page_splits_mixed_nodes_and_deltas_preserve_every_field() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: splitting a full page loses unchanged entries, a
        // page/branch comparison reports unchanged rows, or old leaves revive
        // a scan path instead of participating in ordinary bounded lookup.
        for size in [1, 31, 32, 33, 64, 1024] {
            let mut store = Memory::default();
            let mut expected: BTreeMap<_, _> = (0..size)
                .map(|n| {
                    let e = entry(n);
                    (e.path.clone(), e)
                })
                .collect();
            let mut root = PathIndex::new(&mut store)
                .build(expected.values().cloned().collect())
                .unwrap();
            for n in size..size + 40 {
                let added = entry(n);
                let before = root.clone();
                store.reads = 0;
                store.writes = 0;
                root = PathIndex::new(&mut store)
                    .set(root.as_deref(), &added.path, Some(added.clone()))
                    .unwrap();
                assert!(store.reads <= 257 && store.writes <= 260);
                let delta = PathIndex::new(&mut store)
                    .changes(before.as_deref(), root.as_deref())
                    .unwrap();
                assert_eq!(delta.len(), 1);
                assert!(delta[0].0.is_none());
                assert_entry(delta[0].1.as_ref().unwrap(), &added);
                expected.insert(added.path.clone(), added);
            }
            for n in 0..size + 40 {
                let item = entry(n);
                let before = root.clone();
                root = PathIndex::new(&mut store)
                    .set(root.as_deref(), &item.path, None)
                    .unwrap();
                let delta = PathIndex::new(&mut store)
                    .changes(before.as_deref(), root.as_deref())
                    .unwrap();
                assert_eq!(delta.len(), 1);
                assert_entry(delta[0].0.as_ref().unwrap(), &item);
                assert!(delta[0].1.is_none());
                expected.remove(&item.path);
                if n % 32 == 0 {
                    let actual = PathIndex::new(&mut store).entries(root.as_deref()).unwrap();
                    assert_eq!(actual.len(), expected.len());
                    for (actual, expected) in actual.iter().zip(expected.values()) {
                        assert_entry(actual, expected);
                    }
                }
            }
            assert!(root.is_none());
        }
        let mut store = Memory::default();
        let item = entry(0);
        let leaf = PathIndex::new(&mut store)
            .write(&Node::Leaf {
                entry: item.clone(),
            })
            .unwrap();
        let page = PathIndex::new(&mut store)
            .build(vec![item.clone()])
            .unwrap();
        assert!(PathIndex::new(&mut store)
            .changes(Some(&leaf), page.as_deref())
            .unwrap()
            .is_empty());
        let added = entry(1);
        let new = PathIndex::new(&mut store)
            .set(Some(&leaf), &added.path, Some(added.clone()))
            .unwrap();
        let delta = PathIndex::new(&mut store)
            .changes(Some(&leaf), new.as_deref())
            .unwrap();
        assert_eq!(delta.len(), 1);
        assert!(delta[0].0.is_none());
        assert_entry(delta[0].1.as_ref().unwrap(), &added);
    }

    #[test]
    fn ut_pap_628_malformed_pages_never_become_membership_authority() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a correctly hashed but empty, oversized, unordered,
        // colliding or malformed page is accepted as authenticated membership.
        let mut ordered = (0..32).map(entry).collect::<Vec<_>>();
        ordered.sort_by_key(|e| path_key(&e.path));
        let mut unordered = ordered.clone();
        unordered.swap(0, 1);
        let mut duplicate = ordered.clone();
        duplicate[1] = duplicate[0].clone();
        let mut bad_path = ordered.clone();
        bad_path[0].path = "../escape".into();
        let mut bad_digest = ordered.clone();
        bad_digest[0].sha256 = "invalid".into();
        for entries in [
            Vec::new(),
            (0..33).map(entry).collect(),
            unordered,
            duplicate,
            bad_path,
            bad_digest,
        ] {
            let mut store = Memory::default();
            let root = PathIndex::new(&mut store)
                .write(&Node::Page { entries })
                .unwrap();
            assert!(PathIndex::new(&mut store)
                .get(Some(&root), &entry(0).path)
                .is_err());
            assert!(PathIndex::new(&mut store).entries(Some(&root)).is_err());
        }
    }

    #[test]
    fn ut_pap_628_index_empty_collision_and_corruption() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an altered node is trusted, an absent key aliases another path, or a case collision silently replaces data.
        let mut store = Memory::default();
        assert!(PathIndex::new(&mut store)
            .get(None, "missing")
            .unwrap()
            .is_none());
        assert!(PathIndex::new(&mut store)
            .changes(None, None)
            .unwrap()
            .is_empty());
        let item = entry(0);
        let root = PathIndex::new(&mut store)
            .set(None, &item.path, Some(item.clone()))
            .unwrap();
        assert!(PathIndex::new(&mut store)
            .get(root.as_deref(), "missing")
            .unwrap()
            .is_none());
        let delta = PathIndex::new(&mut store)
            .changes(None, root.as_deref())
            .unwrap();
        assert!(delta[0].0.is_none());
        assert_entry(delta[0].1.as_ref().unwrap(), &item);
        assert_entry(
            &PathIndex::new(&mut store).entries(root.as_deref()).unwrap()[0],
            &item,
        );
        assert!(PathIndex::new(&mut store)
            .get(root.as_deref(), &item.path.to_uppercase())
            .is_err());
        assert!(PathIndex::new(&mut store)
            .get(root.as_deref(), "../outside")
            .is_err());
        assert!(PathIndex::new(&mut store)
            .set(root.as_deref(), "different", Some(item.clone()))
            .is_err());
        assert!(PathIndex::new(&mut store)
            .set(root.as_deref(), &item.path, None)
            .unwrap()
            .is_none());
        store
            .nodes
            .get_mut(root.as_ref().unwrap())
            .unwrap()
            .push(b' ');
        assert!(PathIndex::new(&mut store)
            .get(root.as_deref(), &item.path)
            .unwrap_err()
            .contains("digest mismatch"));
        store.nodes.clear();
        assert!(PathIndex::new(&mut store)
            .get(root.as_deref(), &item.path)
            .unwrap_err()
            .contains("missing"));
    }
}
