//! DET-PAP-341: authenticated local metadata cache and changed-node staging.
use super::{
    coordinated_transfer, copy_atomic, owner_directory,
    path_index::{bytes_digest, NodeStore},
    protect_immutable_file, random_id,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize)]
pub(super) struct Transfer {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub sha256: String,
    pub length: u64,
}

pub(super) struct IndexStore {
    package: PathBuf,
    pub remote_allowed: bool,
    cache: PathBuf,
    pub staged: BTreeMap<String, Transfer>,
    pub visited: BTreeMap<String, PathBuf>,
}

impl IndexStore {
    pub(super) fn new(package: &Path, cache: &Path) -> Result<Self, String> {
        fs::create_dir_all(cache)
            .and_then(|_| owner_directory(cache))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            remote_allowed: true,
            package: package.into(),
            cache: cache.into(),
            staged: BTreeMap::new(),
            visited: BTreeMap::new(),
        })
    }
}

impl NodeStore for IndexStore {
    fn load(&mut self, digest: &str) -> Result<Vec<u8>, String> {
        if !super::path_index::valid_digest(digest) {
            return Err("invalid protected index digest".into());
        }
        let local = self.cache.join(digest);
        self.visited.insert(digest.into(), local.clone());
        if let Some(bytes) = READ_PAGES.with(|pages| {
            pages
                .borrow()
                .as_ref()
                .and_then(|pages| pages.pages.get(digest).cloned())
        }) {
            return Ok(bytes);
        }
        #[cfg(test)]
        super::count_work(|work| work.index_reads += 1);
        if let Ok(bytes) = fs::read(&local) {
            if bytes_digest(&bytes) == digest {
                remember(digest, &bytes);
                return Ok(bytes);
            }
            let evidence = self
                .cache
                .join(format!(".corrupt-{digest}-{}", random_id()?));
            fs::rename(&local, evidence).map_err(|e| e.to_string())?;
        }
        if !self.remote_allowed {
            return Err("required authenticated metadata is unavailable; restore the library location and retry".into());
        }
        // Missing or damaged metadata repairs only this addressed node.
        let temporary = self.cache.join(format!(".read-{}", random_id()?));
        let result = (|| {
            copy_atomic(&self.package.join("index").join(digest), &temporary)
                .map_err(|e| e.to_string())?;
            let bytes = fs::read(&temporary).map_err(|e| e.to_string())?;
            if bytes_digest(&bytes) != digest {
                return Err("protected index node failed verification".into());
            }
            fs::rename(&temporary, &local).map_err(|e| e.to_string())?;
            protect_immutable_file(&local).map_err(|e| e.to_string())?;
            remember(digest, &bytes);
            Ok(bytes)
        })();
        let _ = fs::remove_file(temporary);
        result
    }

    fn save(&mut self, digest: &str, bytes: &[u8]) -> Result<(), String> {
        if !super::path_index::valid_digest(digest) {
            return Err("invalid protected index digest".into());
        }
        #[cfg(test)]
        super::count_work(|work| work.index_writes += 1);
        if bytes_digest(bytes) != digest {
            return Err("cannot stage an incorrectly addressed index node".into());
        }
        let local = self.cache.join(digest);
        let valid = fs::read(&local).is_ok_and(|old| old == bytes);
        if !valid {
            let temporary = self.cache.join(format!(".write-{}", random_id()?));
            let result = (|| {
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(&temporary).map_err(|e| e.to_string())?;
                file.write_all(bytes).map_err(|e| e.to_string())?;
                drop(file);
                // Issue #1754: this is a cache. A node is handed to the
                // device without a device cache flush; `load` checks every
                // node against its digest and fetches a damaged one again.
                crate::record_index::hand_to_device(&temporary).map_err(|e| e.to_string())?;
                fs::rename(&temporary, &local).map_err(|e| e.to_string())?;
                protect_immutable_file(&local).map_err(|e| e.to_string())
            })();
            let _ = fs::remove_file(temporary);
            result?;
        }
        self.staged.insert(
            digest.into(),
            Transfer {
                source: local,
                destination: self.package.join("index").join(digest),
                sha256: digest.into(),
                length: bytes.len() as u64,
            },
        );
        Ok(())
    }
}

pub(super) fn publish_batch(transfers: &[Transfer], staging: &Path) -> Result<(), String> {
    if transfers.is_empty() {
        return Ok(());
    }
    for (position, batch) in transfers.chunks(128).enumerate() {
        publish_chunk(batch, staging)?;
        super::progress::advance_by(batch.len() as u64);
        super::startup::report(
            "indexing",
            Some((position * 128 + batch.len()).min(transfers.len())),
            Some(transfers.len()),
        );
    }
    Ok(())
}

fn publish_chunk(transfers: &[Transfer], staging: &Path) -> Result<(), String> {
    if transfers.iter().any(|t| super::cloud_path(&t.destination)) {
        let plan = staging.join(format!(".batch-{}.json", random_id()?));
        let receipt = staging.join(format!(".receipt-{}.json", random_id()?));
        let result = (|| {
            super::write_json_atomic(&plan, &transfers).map_err(|e| e.to_string())?;
            coordinated_transfer("batch", &plan, &receipt).map_err(|e| e.to_string())?;
            let observed: serde_json::Value =
                super::read_json(&receipt).map_err(|e| e.to_string())?;
            if observed
                != serde_json::json!({"completed": transfers.len(), "total": transfers.len()})
            {
                return Err("storage coordinator did not verify the complete changed batch".into());
            }
            Ok(())
        })();
        let _ = fs::remove_file(plan);
        let _ = fs::remove_file(receipt);
        result
    } else {
        // Issue #1754: the files of a batch are immutable and nothing
        // selects them before the generation and HEAD are written after
        // this returns. Each is handed to the device; one full flush per
        // folder then makes the whole batch durable.
        let mut folders = std::collections::BTreeSet::new();
        for transfer in transfers {
            super::copy_handed(&transfer.source, &transfer.destination)
                .map_err(|e| e.to_string())?;
            let (digest, length) =
                super::digest_file(&transfer.destination).map_err(|e| e.to_string())?;
            if digest != transfer.sha256 || length != transfer.length {
                return Err("changed protected object failed verification".into());
            }
            protect_immutable_file(&transfer.destination).map_err(|e| e.to_string())?;
            folders.extend(transfer.destination.parent().map(Path::to_path_buf));
        }
        for folder in folders {
            super::sync_directory(&folder).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

// REQ-PAP-346: synchronous, operation-local reuse of immutable read proofs.
const READ_SCOPE_BYTES: usize = 8 * 1024 * 1024;
#[derive(Default)]
struct ReadPages {
    bytes: usize,
    pages: BTreeMap<String, Vec<u8>>,
}
thread_local! {static READ_PAGES: std::cell::RefCell<Option<ReadPages>> = const { std::cell::RefCell::new(None) };}
pub(crate) struct ReadScope {
    owner: bool,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
pub(crate) fn read_scope() -> ReadScope {
    let owner = READ_PAGES.with(|pages| {
        let mut pages = pages.borrow_mut();
        if pages.is_some() {
            false
        } else {
            *pages = Some(ReadPages::default());
            true
        }
    });
    ReadScope {
        owner,
        _thread: std::marker::PhantomData,
    }
}
impl Drop for ReadScope {
    fn drop(&mut self) {
        if self.owner {
            READ_PAGES.with(|p| *p.borrow_mut() = None);
        }
    }
}
fn remember(digest: &str, bytes: &[u8]) {
    if bytes.len() > READ_SCOPE_BYTES {
        return;
    }
    READ_PAGES.with(|pages| {
        if let Some(pages) = pages.borrow_mut().as_mut() {
            if pages.pages.contains_key(digest) {
                return;
            }
            if pages.bytes + bytes.len() > READ_SCOPE_BYTES {
                pages.pages.clear();
                pages.bytes = 0;
            }
            pages.bytes += bytes.len();
            pages.pages.insert(digest.into(), bytes.into());
        }
    });
}

#[cfg(test)]
mod read_scope_tests {
    use super::*;
    #[test]
    fn ut_pap_628_read_scope_reuses_proofs_without_persistent_trust() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: repeated proof paths hit disk each time, a corrupt
        // next operation inherits old trust, or a large read exceeds the bound.
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let package = root.path().join("package");
        let bytes = b"authenticated immutable page";
        let digest = bytes_digest(bytes);
        let mut store = IndexStore::new(&package, &cache).unwrap();
        store.remote_allowed = false;
        fs::write(cache.join(&digest), bytes).unwrap();
        super::super::WORK.with(|w| w.set(super::super::WorkCount::default()));
        {
            let _scope = read_scope();
            assert_eq!(store.load(&digest).unwrap(), bytes);
            let mut second = IndexStore::new(&package, &cache).unwrap();
            second.remote_allowed = false;
            {
                let _nested = read_scope();
                assert_eq!(second.load(&digest).unwrap(), bytes);
            }
            assert_eq!(store.load(&digest).unwrap(), bytes);
            assert_eq!(super::super::WORK.with(|w| w.get()).index_reads, 1);
            fs::write(cache.join(&digest), b"corrupt").unwrap();
            assert_eq!(store.load(&digest).unwrap(), bytes);
            let other = b"distinct bytes";
            let key = bytes_digest(other);
            fs::write(cache.join(&key), other).unwrap();
            assert_eq!(store.load(&key).unwrap(), other);
            remember("large-a", &vec![1; READ_SCOPE_BYTES]);
            remember("large-b", &vec![2; READ_SCOPE_BYTES]);
            remember("too-large", &vec![3; READ_SCOPE_BYTES + 1]);
            READ_PAGES.with(|p| {
                let p = p.borrow();
                let p = p.as_ref().unwrap();
                assert_eq!(p.bytes, READ_SCOPE_BYTES);
                assert_eq!(p.pages.len(), 1);
                assert!(p.pages.contains_key("large-b"));
            });
        }
        {
            let _scope = read_scope();
            assert!(store.load(&digest).is_err());
        }
        fs::write(cache.join(&digest), bytes).unwrap();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _scope = read_scope();
            store.load(&digest).unwrap();
            panic!("scope unwind");
        }));
        assert!(panic.is_err());
        fs::remove_file(cache.join(&digest)).unwrap();
        {
            let _scope = read_scope();
            assert!(store.load(&digest).is_err());
        }
        assert_eq!(super::super::WORK.with(|w| w.get()).index_writes, 0);
    }
}
