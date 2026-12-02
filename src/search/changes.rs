//! REQ-PAP-346 / DET-PAP-341: durable, per-document derived-index invalidation.
//! This journal is local derived state. It must precede the authoritative write;
//! only a matching token may be acknowledged after both index commits succeed.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

const DIRECTORY: &str = "search-pending-v1";
static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>> = OnceLock::new();
static DERIVED_ROOTS: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Change {
    pub token: String,
    pub body: bool,
}

pub(crate) fn register(profile: &Path, derived: &Path) -> io::Result<()> {
    let profile = fs::canonicalize(profile)?;
    DERIVED_ROOTS
        .get_or_init(Default::default)
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?
        .insert(profile, derived.to_path_buf());
    Ok(())
}

fn derived(profile: &Path) -> io::Result<PathBuf> {
    let profile = fs::canonicalize(profile)?;
    Ok(DERIVED_ROOTS
        .get_or_init(Default::default)
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?
        .get(&profile)
        .cloned()
        .unwrap_or_else(|| profile.join("derived")))
}

fn key(profile: &Path, id: &str) -> io::Result<PathBuf> {
    if !crate::store::valid_id(id) {
        return Err(io::Error::other("invalid search document key"));
    }
    // Keys are encoded rather than used as path components, including legacy ids.
    Ok(derived(profile)?
        .join(DIRECTORY)
        .join(crate::store::hex(id.as_bytes())))
}

pub(crate) fn locked<T>(
    profile: &Path,
    id: &str,
    action: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    let (key, lock) = lock_for(profile, id)?;
    let _guard = lock.lock().map_err(|e| io::Error::other(e.to_string()))?;
    action(&key)
}

pub(crate) fn lock_for(profile: &Path, id: &str) -> io::Result<(PathBuf, Arc<Mutex<()>>)> {
    let key = key(profile, id)?;
    let lock = {
        let mut locks = LOCKS
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| io::Error::other(e.to_string()))?;
        let lock = locks.get(&key).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(key.clone(), Arc::downgrade(&lock));
        lock
    };
    Ok((key, lock))
}

pub(crate) fn read(key: &Path) -> io::Result<Option<Change>> {
    match fs::read(key) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(io::Error::other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn record(key: &Path, body: bool) -> io::Result<Change> {
    let old = read(key)?;
    let directory = key.parent().expect("pending directory");
    let derived = directory.parent().expect("derived directory");
    // Never recreate a retired profile. Both creates have an existing parent.
    for path in [derived, directory] {
        match fs::create_dir(path) {
            Ok(()) => crate::library_fs::sync_path_unwrapped(path.parent().unwrap())?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => (),
            Err(e) => return Err(e),
        }
    }
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    let change = Change {
        token: crate::store::hex(&random),
        body: body || old.is_some_and(|old| old.body),
    };
    let temporary = key.with_extension("tmp");
    fs::write(
        &temporary,
        serde_json::to_vec(&change).map_err(io::Error::other)?,
    )?;
    crate::library_fs::sync_path_unwrapped(&temporary)?;
    fs::rename(&temporary, key)?;
    crate::library_fs::sync_path_unwrapped(directory)?;
    Ok(change)
}

pub(crate) fn acknowledge(key: &Path, selected: &Change) -> io::Result<()> {
    if read(key)?.as_ref() == Some(selected) {
        fs::remove_file(key)?;
        crate::library_fs::sync_path_unwrapped(key.parent().unwrap())?;
    }
    Ok(())
}

pub(crate) fn snapshot(profile: &Path) -> io::Result<Vec<(String, Change)>> {
    snapshot_checked(profile, || Ok(()))
}

pub(crate) fn has_pending(profile: &Path) -> io::Result<bool> {
    match fs::read_dir(derived(profile)?.join(DIRECTORY)) {
        Ok(mut entries) => Ok(entries
            .any(|entry| entry.is_err() || entry.is_ok_and(|e| e.path().extension().is_none()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) fn snapshot_checked(
    profile: &Path,
    mut check: impl FnMut() -> io::Result<()>,
) -> io::Result<Vec<(String, Change)>> {
    let directory = derived(profile)?.join(DIRECTORY);
    check()?;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut result = Vec::new();
    for entry in entries {
        check()?;
        let path = entry?.path();
        if path.extension().is_some() {
            continue;
        }
        let hex = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::other("invalid search change key"))?;
        if hex.len() % 2 != 0 {
            return Err(io::Error::other("invalid search change key"));
        }
        let bytes = hex
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                std::str::from_utf8(pair)
                    .ok()
                    .and_then(|s| u8::from_str_radix(s, 16).ok())
                    .ok_or_else(|| io::Error::other("invalid search change key"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let id = String::from_utf8(bytes).map_err(io::Error::other)?;
        if !crate::store::valid_id(&id) {
            return Err(io::Error::other("invalid search document key"));
        }
        // The token and source are read under the same lock by the consumer.
        // A file disappearing here was acknowledged by another consumer.
        if let Some(change) = read(&path)? {
            result.push((id, change));
        }
    }
    Ok(result)
}

/// Enroll document source paths including destination renames and deletions.
pub(crate) fn with_source_change<T>(
    path: &Path,
    action: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    with_source_changes(&[path], action)
}

pub(crate) fn with_source_changes<T>(
    paths: &[&Path],
    action: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let mut selected = std::collections::BTreeMap::<PathBuf, (Arc<Mutex<()>>, bool)>::new();
    for path in paths {
        // REQ-PAP-355: an independent consumer owns summary invalidation.
        crate::library_preparation::invalidate(path)?;
        crate::library_thumbnails::invalidate(path);
        let filename = path.file_name().and_then(|s| s.to_str());
        let (document, body) = match filename {
            Some("document.html") => (path.parent(), true),
            Some("meta.json") => (path.parent(), false),
            _ if path
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "documents") =>
            {
                (Some(*path), true)
            }
            _ => continue,
        };
        let Some(document) = document else {
            continue;
        };
        let Some(documents) = document
            .parent()
            .filter(|parent| parent.file_name().is_some_and(|n| n == "documents"))
        else {
            continue;
        };
        let Some(profile) = documents.parent() else {
            continue;
        };
        let Some(id) = document.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !crate::store::valid_id(id) {
            continue;
        }
        let (key, lock) = lock_for(profile, id)?;
        let entry = selected.entry(key).or_insert((lock, false));
        entry.1 |= body;
    }
    let _guards = selected
        .values()
        .map(|(lock, _)| lock.lock().map_err(|e| io::Error::other(e.to_string())))
        .collect::<io::Result<Vec<_>>>()?;
    for (key, (_, body)) in &selected {
        record(key, *body)?;
    }
    action()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_628_directory_preparation_never_invalidates_unchanged_content() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: mkdir-p during publication leaves an unchanged document
        // permanently pending, or erases an actual metadata/body invalidation.
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::DocumentStore::new(
            root.path().join("documents"),
            "0123456789abcdef".into(),
        )
        .unwrap();
        let meta = store.create("directory preparation", "plain", "").unwrap();
        let directory = store.dir(&meta.id);
        let body = fs::read(directory.join("document.html")).unwrap();
        locked(root.path(), &meta.id, |key| {
            let change = read(key)?.unwrap();
            acknowledge(key, &change)
        })
        .unwrap();
        crate::library_fs::create_dir_all(&directory).unwrap();
        crate::library_fs::create_dir_all(directory.join("attachments/new")).unwrap();
        store
            .write_published(&meta.id, 0, "immutable signed artifact")
            .unwrap();
        assert!(crate::library_fs::create_dir(&directory).is_err());
        let empty = root.path().join("documents/empty");
        crate::library_fs::create_dir(&empty).unwrap();
        crate::library_fs::create_dir_all(&empty).unwrap();
        assert!(
            snapshot(root.path()).unwrap().is_empty(),
            "directories are not searchable content changes"
        );
        assert_eq!(fs::read(directory.join("document.html")).unwrap(), body);
        store.set_archived(&meta.id, true, None).unwrap();
        let pending = snapshot(root.path()).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(!pending[0].1.body);
        crate::library_fs::create_dir_all(&directory).unwrap();
        assert_eq!(
            snapshot(root.path()).unwrap(),
            pending,
            "preserve exact token and metadata-only flag"
        );
        crate::library_fs::write(directory.join("document.html"), &body).unwrap();
        assert!(
            snapshot(root.path()).unwrap()[0].1.body,
            "actual body writes still invalidate"
        );
    }

    #[test]
    fn ut_pap_628_derived_change_keys_cannot_escape_the_document_root() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a forged local derived key is decoded into ../ and
        // causes search to read or modify files outside its document package.
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("derived").join(DIRECTORY);
        fs::create_dir_all(&directory).unwrap();
        for id in ["../outside", "/absolute", "", "a/b"] {
            assert!(locked(root.path(), id, |_| Ok(())).is_err());
            if id.is_empty() {
                continue;
            }
            let path = directory.join(crate::store::hex(id.as_bytes()));
            fs::write(&path, br#"{"token":"x","body":true}"#).unwrap();
            assert!(snapshot(root.path()).is_err());
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn ut_pap_628_prewrite_tokens_survive_restart_and_preserve_body_changes() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an authoritative write begins without durable pending
        // work, metadata erases body work, or an old acknowledgement loses a save.
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::DocumentStore::new(
            root.path().join("documents"),
            "0123456789abcdef".into(),
        )
        .unwrap();
        let meta = store.create("journal test", "plain", "").unwrap();
        let pending = snapshot(root.path()).unwrap();
        assert_eq!(
            pending.len(),
            1,
            "source creation must enroll before returning"
        );
        assert_eq!(pending[0].0, meta.id);
        assert!(pending[0].1.body);
        locked(root.path(), &meta.id, |key| {
            let first = read(key)?.unwrap();
            let second = record(key, false)?;
            assert_ne!(first.token, second.token);
            assert!(second.body);
            acknowledge(key, &first)?;
            assert_eq!(read(key)?, Some(second.clone()));
            acknowledge(key, &second)?;
            assert_eq!(read(key)?, None);
            Ok(())
        })
        .unwrap();
        store.set_archived(&meta.id, true, None).unwrap();
        assert!(!snapshot(root.path()).unwrap()[0].1.body);
        store.delete(&meta.id).unwrap();
        assert!(snapshot(root.path()).unwrap()[0].1.body);
        assert!(!store.dir(&meta.id).exists());
    }

    #[test]
    fn ut_pap_628_prewrite_failure_and_cross_handle_serialization() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: failed invalidation still mutates source bytes or two
        // handles overlap indexing and mutation, allowing a lost acknowledgement.
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("documents")).unwrap();
        fs::write(root.path().join("derived"), "blocked").unwrap();
        let source = root.path().join("documents/id/meta.json");
        let mut called = false;
        assert!(with_source_change(&source, || {
            called = true;
            Ok(())
        })
        .is_err());
        assert!(!called);
        fs::remove_file(root.path().join("derived")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let profile = root.path().to_path_buf();
        let join = locked(root.path(), "id", |_| {
            let join = std::thread::spawn(move || {
                locked(&profile, "id", |_| {
                    tx.send(()).unwrap();
                    Ok(())
                })
                .unwrap()
            });
            assert!(rx
                .recv_timeout(std::time::Duration::from_millis(30))
                .is_err());
            Ok(join)
        })
        .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        join.join().unwrap();
        let removed = root.path().join("removed");
        assert!(locked(&removed, "id", |key| record(key, true)).is_err());
        assert!(!removed.exists());
    }
}
